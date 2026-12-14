use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{digest, ExpectedRevision, SyncRevision};
use crate::file_lock::try_lock_exclusive;
use crate::local::{sha256_bytes, sha256_file};
use crate::store::{
    cover_extension_for_mime, cover_mime_for_extension, is_valid_sha256_hex, MAX_COVER_BYTES,
};
use crate::webdav::{is_strong_etag, safe_relative, WebDavClient};
use crate::{CoreError, ReaderStore};

pub const THUMBNAILS_SUBDIR: &str = "thumbnails";
pub const THUMBNAILS_INDEX_FILENAME: &str = "index-v1.json";
const MAX_CAS_ATTEMPTS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThumbnailIndexEntry {
    pub sha256: String,
    pub mime: String,
    pub byte_size: u64,
    pub updated_at: String,
}

impl ThumbnailIndexEntry {
    pub fn validate(&self) -> Result<(), CoreError> {
        if !is_valid_sha256_hex(&self.sha256)
            || cover_extension_for_mime(&self.mime).is_none()
            || self.byte_size == 0
            || self.byte_size > MAX_COVER_BYTES as u64
            || self.updated_at.trim().is_empty()
        {
            return Err(CoreError::InvalidSnapshot);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThumbnailIndexSnapshot {
    pub schema_version: u32,
    #[serde(default)]
    pub works: BTreeMap<String, ThumbnailIndexEntry>,
}

impl Default for ThumbnailIndexSnapshot {
    fn default() -> Self {
        Self {
            schema_version: 1,
            works: BTreeMap::new(),
        }
    }
}

impl ThumbnailIndexSnapshot {
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.schema_version != 1 {
            return Err(CoreError::InvalidSnapshot);
        }
        for (work_id, entry) in &self.works {
            if work_id.trim().is_empty() {
                return Err(CoreError::InvalidSnapshot);
            }
            entry.validate()?;
        }
        Ok(())
    }

    pub fn canonical_bytes(&self) -> Result<Vec<u8>, CoreError> {
        self.validate()?;
        Ok(serde_json::to_vec(self)?)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, CoreError> {
        let snapshot: Self =
            serde_json::from_slice(bytes).map_err(|_| CoreError::InvalidSnapshot)?;
        snapshot.validate()?;
        Ok(snapshot)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThumbnailSyncOutcome {
    pub uploaded_blobs: usize,
    pub downloaded_blobs: usize,
    pub cached_works: usize,
    pub index_updated: bool,
}

pub fn thumbnails_webdav_dir_href(sync_href: &str) -> Result<String, CoreError> {
    if !safe_relative(sync_href) {
        return Err(CoreError::InvalidDavPath);
    }
    let trimmed = sync_href.trim_start_matches('/');
    if trimmed.is_empty() || trimmed.ends_with('/') {
        return Err(CoreError::InvalidDavPath);
    }
    let href = match trimmed.rsplit_once('/') {
        Some((parent, _)) if !parent.trim_end_matches('/').is_empty() => {
            format!("{}/{THUMBNAILS_SUBDIR}", parent.trim_end_matches('/'))
        }
        _ => THUMBNAILS_SUBDIR.to_owned(),
    };
    if !safe_relative(&href) {
        return Err(CoreError::InvalidDavPath);
    }
    Ok(href)
}

pub fn thumbnails_webdav_index_href(sync_href: &str) -> Result<String, CoreError> {
    let dir = thumbnails_webdav_dir_href(sync_href)?;
    let href = format!("{dir}/{THUMBNAILS_INDEX_FILENAME}");
    if !safe_relative(&href) {
        return Err(CoreError::InvalidDavPath);
    }
    Ok(href)
}

pub fn thumbnails_webdav_blob_href(
    sync_href: &str,
    sha256: &str,
    mime: &str,
) -> Result<String, CoreError> {
    if !is_valid_sha256_hex(sha256) {
        return Err(CoreError::InvalidDavPath);
    }
    let ext = cover_extension_for_mime(mime).ok_or_else(|| CoreError::UnsupportedFormat {
        path: "thumbnail".into(),
        detail: format!("Unsupported thumbnail type '{mime}'"),
    })?;
    let dir = thumbnails_webdav_dir_href(sync_href)?;
    let href = format!("{dir}/{sha256}.{ext}");
    if !safe_relative(&href) {
        return Err(CoreError::InvalidDavPath);
    }
    Ok(href)
}

fn compare_iso_timestamps(a: &str, b: &str) -> Ordering {
    match (
        chrono::DateTime::parse_from_rfc3339(a),
        chrono::DateTime::parse_from_rfc3339(b),
    ) {
        (Ok(ta), Ok(tb)) => ta.cmp(&tb),
        (Ok(_), Err(_)) => Ordering::Greater,
        (Err(_), Ok(_)) => Ordering::Less,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

fn is_newer_entry(candidate: &ThumbnailIndexEntry, existing: &ThumbnailIndexEntry) -> bool {
    match compare_iso_timestamps(&candidate.updated_at, &existing.updated_at) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => (
            candidate.sha256.as_str(),
            candidate.mime.as_str(),
            candidate.byte_size,
        ) > (
            existing.sha256.as_str(),
            existing.mime.as_str(),
            existing.byte_size,
        ),
    }
}

pub fn merge_thumbnail_indices(
    local: &ThumbnailIndexSnapshot,
    remote: Option<&ThumbnailIndexSnapshot>,
    work_aliases: &BTreeMap<String, String>,
    deleted_work_ids: &BTreeSet<String>,
) -> ThumbnailIndexSnapshot {
    let mut merged = ThumbnailIndexSnapshot::default();
    let mut insert = |raw_work_id: &str, entry: &ThumbnailIndexEntry| {
        let canonical = work_aliases
            .get(raw_work_id)
            .map(String::as_str)
            .unwrap_or(raw_work_id);
        if deleted_work_ids.contains(canonical) || deleted_work_ids.contains(raw_work_id) {
            return;
        }
        match merged.works.get(canonical) {
            Some(existing) if !is_newer_entry(entry, existing) => {}
            _ => {
                merged.works.insert(canonical.to_owned(), entry.clone());
            }
        }
    };
    if let Some(remote) = remote {
        for (work_id, entry) in &remote.works {
            insert(work_id, entry);
        }
    }
    for (work_id, entry) in &local.works {
        insert(work_id, entry);
    }
    merged
}

pub trait ThumbnailSyncAdapter {
    fn read_index(&self) -> Result<Option<(SyncRevision, ThumbnailIndexSnapshot)>, CoreError>;
    fn write_index(
        &self,
        expected: &ExpectedRevision,
        snapshot: &ThumbnailIndexSnapshot,
    ) -> Result<SyncRevision, CoreError>;
    fn read_blob(&self, sha256: &str, mime: &str) -> Result<Option<Vec<u8>>, CoreError>;
    fn put_blob_if_missing(&self, sha256: &str, mime: &str, bytes: &[u8])
        -> Result<bool, CoreError>;
}

pub struct WebDavThumbnailSyncAdapter {
    client: WebDavClient,
    sync_href: String,
    index_href: String,
}

impl WebDavThumbnailSyncAdapter {
    pub fn new(client: WebDavClient) -> Result<Self, CoreError> {
        let sync_href = client.sync_href().to_owned();
        let index_href = thumbnails_webdav_index_href(&sync_href)?;
        Ok(Self {
            client,
            sync_href,
            index_href,
        })
    }

    pub fn index_href(&self) -> &str {
        &self.index_href
    }
}

impl ThumbnailSyncAdapter for WebDavThumbnailSyncAdapter {
    fn read_index(&self) -> Result<Option<(SyncRevision, ThumbnailIndexSnapshot)>, CoreError> {
        let Some((bytes, etag)) = self.client.get_bytes(&self.index_href)? else {
            return Ok(None);
        };
        let revision = etag
            .filter(|tag| is_strong_etag(tag))
            .ok_or(CoreError::WeakValidator)?;
        let snapshot = ThumbnailIndexSnapshot::from_bytes(&bytes)?;
        Ok(Some((revision, snapshot)))
    }

    fn write_index(
        &self,
        expected: &ExpectedRevision,
        snapshot: &ThumbnailIndexSnapshot,
    ) -> Result<SyncRevision, CoreError> {
        let bytes = snapshot.canonical_bytes()?;
        let failure = match self.client.put_bytes_conditional(&self.index_href, &bytes, expected) {
            Ok(Some(etag)) if is_strong_etag(&etag) => return Ok(etag),
            Ok(Some(_)) => return Err(CoreError::WeakValidator),
            Ok(None) => CoreError::Network,
            Err(error @ CoreError::Network) => error,
            Err(error) => return Err(error),
        };
        if let Some((revision, remote)) = self.read_index()? {
            if digest(&remote.canonical_bytes()?) == digest(&bytes) {
                return Ok(revision);
            }
        }
        Err(failure)
    }

    fn read_blob(&self, sha256: &str, mime: &str) -> Result<Option<Vec<u8>>, CoreError> {
        let href = thumbnails_webdav_blob_href(&self.sync_href, sha256, mime)?;
        Ok(self.client.get_bytes(&href)?.map(|(bytes, _)| bytes))
    }

    fn put_blob_if_missing(
        &self,
        sha256: &str,
        mime: &str,
        bytes: &[u8],
    ) -> Result<bool, CoreError> {
        let href = thumbnails_webdav_blob_href(&self.sync_href, sha256, mime)?;
        match self.client.put_bytes_conditional_with_content_type(
            &href,
            bytes,
            &ExpectedRevision::Missing,
            mime,
        ) {
            Ok(_) => Ok(true),
            Err(CoreError::PreconditionFailed) => Ok(false),
            Err(error) => Err(error),
        }
    }
}

struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub struct DirectoryThumbnailSyncAdapter {
    directory: PathBuf,
}

impl DirectoryThumbnailSyncAdapter {
    pub fn new(directory: impl AsRef<Path>) -> Self {
        Self {
            directory: directory.as_ref().to_owned(),
        }
    }

    pub fn dir_path(&self) -> PathBuf {
        self.directory.join(THUMBNAILS_SUBDIR)
    }

    pub fn index_path(&self) -> PathBuf {
        self.dir_path().join(THUMBNAILS_INDEX_FILENAME)
    }

    fn blob_path(&self, sha256: &str, mime: &str) -> Result<PathBuf, CoreError> {
        if !is_valid_sha256_hex(sha256) {
            return Err(CoreError::InvalidDavPath);
        }
        let ext = cover_extension_for_mime(mime).ok_or_else(|| CoreError::UnsupportedFormat {
            path: "thumbnail".into(),
            detail: format!("Unsupported thumbnail type '{mime}'"),
        })?;
        Ok(self.dir_path().join(format!("{sha256}.{ext}")))
    }

    fn lock(&self) -> Result<File, CoreError> {
        let dir = self.dir_path();
        fs::create_dir_all(&dir)?;
        let path = dir.join(".lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        for _ in 0..100 {
            match try_lock_exclusive(&file) {
                Ok(()) => return Ok(file),
                Err(fs::TryLockError::WouldBlock) => {
                    thread::sleep(Duration::from_millis(20));
                }
                Err(fs::TryLockError::Error(error)) => return Err(error.into()),
            }
        }
        Err(CoreError::PreconditionFailed)
    }
}

impl ThumbnailSyncAdapter for DirectoryThumbnailSyncAdapter {
    fn read_index(&self) -> Result<Option<(SyncRevision, ThumbnailIndexSnapshot)>, CoreError> {
        let bytes = match fs::read(self.index_path()) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let snapshot = ThumbnailIndexSnapshot::from_bytes(&bytes)?;
        let revision = format!("\"{}\"", digest(&snapshot.canonical_bytes()?));
        Ok(Some((revision, snapshot)))
    }

    fn write_index(
        &self,
        expected: &ExpectedRevision,
        snapshot: &ThumbnailIndexSnapshot,
    ) -> Result<SyncRevision, CoreError> {
        let bytes = snapshot.canonical_bytes()?;
        let dir = self.dir_path();
        fs::create_dir_all(&dir)?;
        let _lock = self.lock()?;
        match (expected, self.read_index()?) {
            (ExpectedRevision::Missing, None) => {}
            (ExpectedRevision::Exact(expected), Some((current, _))) if *expected == current => {}
            _ => return Err(CoreError::PreconditionFailed),
        }
        let part = RemoveOnDrop(dir.join(format!(".{}.part", Uuid::new_v4())));
        let mut file = File::create(&part.0)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&part.0, self.index_path())?;
        #[cfg(unix)]
        File::open(&dir)?.sync_all()?;
        Ok(format!("\"{}\"", digest(&bytes)))
    }

    fn read_blob(&self, sha256: &str, mime: &str) -> Result<Option<Vec<u8>>, CoreError> {
        let path = self.blob_path(sha256, mime)?;
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn put_blob_if_missing(
        &self,
        sha256: &str,
        mime: &str,
        bytes: &[u8],
    ) -> Result<bool, CoreError> {
        let dir = self.dir_path();
        fs::create_dir_all(&dir)?;
        let target = self.blob_path(sha256, mime)?;
        if target.is_file()
            && sha256_file(&target)
                .is_ok_and(|(hash, size)| hash == sha256 && size == bytes.len() as u64)
        {
            return Ok(false);
        }
        let part = RemoveOnDrop(dir.join(format!(".{sha256}-{}.part", Uuid::new_v4())));
        let mut file = File::create(&part.0)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        match fs::rename(&part.0, &target) {
            Ok(()) => {
                #[cfg(unix)]
                let _ = File::open(&dir).and_then(|d| d.sync_all());
                Ok(true)
            }
            Err(error) => {
                if target.is_file()
                    && sha256_file(&target)
                        .is_ok_and(|(hash, size)| hash == sha256 && size == bytes.len() as u64)
                {
                    Ok(false)
                } else {
                    Err(error.into())
                }
            }
        }
    }
}

struct LocalThumbnailRecord {
    entry: ThumbnailIndexEntry,
    path: PathBuf,
}

fn capture_local_thumbnails(
    store: &ReaderStore,
) -> Result<BTreeMap<String, LocalThumbnailRecord>, CoreError> {
    let mut stmt = store.conn.prepare(
        "SELECT work_id, cover_path, cover_sha256, cover_mime, cover_updated_at, updated_at
         FROM works
         WHERE cover_path IS NOT NULL AND trim(cover_path) <> ''",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, String>(5)?,
        ))
    })?;
    let mut records = BTreeMap::new();
    for row in rows {
        let (work_id, cover_path, stored_sha, stored_mime, cover_updated_at, work_updated_at) =
            row?;
        let path = PathBuf::from(&cover_path);
        let Ok((computed_sha, byte_size)) = sha256_file(&path) else {
            continue;
        };
        if byte_size == 0 || byte_size > MAX_COVER_BYTES as u64 {
            continue;
        }
        if let Some(expected_sha) = stored_sha.as_deref().filter(|s| is_valid_sha256_hex(s)) {
            if expected_sha != computed_sha {
                continue;
            }
        }
        let mime = stored_mime
            .as_deref()
            .filter(|m| cover_extension_for_mime(m).is_some())
            .or_else(|| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .and_then(cover_mime_for_extension)
            });
        let Some(mime) = mime else {
            continue;
        };
        let updated_at = cover_updated_at
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(work_updated_at);
        let entry = ThumbnailIndexEntry {
            sha256: computed_sha,
            mime: mime.to_owned(),
            byte_size,
            updated_at,
        };
        if entry.validate().is_ok() {
            records.insert(work_id, LocalThumbnailRecord { entry, path });
        }
    }
    Ok(records)
}

fn load_work_aliases(
    store: &ReaderStore,
    target_id: &str,
) -> Result<BTreeMap<String, String>, CoreError> {
    let mut stmt = store.conn.prepare(
        "SELECT alias_id, canonical_id FROM sync_aliases WHERE target_id = ?1 AND kind = 'work'",
    )?;
    let rows = stmt.query_map([target_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut map = BTreeMap::new();
    for row in rows {
        let (alias_id, canonical_id) = row?;
        map.insert(alias_id, canonical_id);
    }
    Ok(map)
}

fn load_deleted_work_ids(store: &ReaderStore) -> Result<BTreeSet<String>, CoreError> {
    let mut stmt = store
        .conn
        .prepare("SELECT entity_id FROM deleted_entities WHERE entity_kind = 'work'")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut set = BTreeSet::new();
    for row in rows {
        set.insert(row?);
    }
    Ok(set)
}

pub fn sync_thumbnails_with_adapter(
    store: &ReaderStore,
    target_id: &str,
    adapter: &dyn ThumbnailSyncAdapter,
) -> Result<ThumbnailSyncOutcome, CoreError> {
    if store.sync_offline()? {
        return Err(CoreError::Offline);
    }

    let work_aliases = load_work_aliases(store, target_id)?;
    let deleted_work_ids = load_deleted_work_ids(store)?;
    let local_records = capture_local_thumbnails(store)?;
    let mut local_snapshot = ThumbnailIndexSnapshot::default();
    let mut local_paths_by_sha: BTreeMap<String, PathBuf> = BTreeMap::new();
    for (work_id, record) in &local_records {
        local_paths_by_sha
            .entry(record.entry.sha256.clone())
            .or_insert_with(|| record.path.clone());
        local_snapshot
            .works
            .insert(work_id.clone(), record.entry.clone());
    }

    let mut uploaded_shas: BTreeSet<String> = BTreeSet::new();
    let mut outcome = ThumbnailSyncOutcome::default();
    let mut final_merged: Option<ThumbnailIndexSnapshot> = None;

    for _ in 0..MAX_CAS_ATTEMPTS {
        if store.sync_offline()? {
            return Err(CoreError::Offline);
        }
        let remote = adapter.read_index()?;
        let remote_snapshot = remote.as_ref().map(|(_, snap)| snap);
        let merged = merge_thumbnail_indices(
            &local_snapshot,
            remote_snapshot,
            &work_aliases,
            &deleted_work_ids,
        );

        let remote_shas: BTreeSet<&str> = remote_snapshot
            .into_iter()
            .flat_map(|snap| snap.works.values().map(|entry| entry.sha256.as_str()))
            .collect();

        // Upload any new content-addressed blobs before publishing index-v1.json so
        // no peer observes an index entry pointing at an unuploaded blob.
        for entry in merged.works.values() {
            if remote_shas.contains(entry.sha256.as_str())
                || uploaded_shas.contains(&entry.sha256)
            {
                continue;
            }
            let Some(local_path) = local_paths_by_sha.get(&entry.sha256) else {
                continue;
            };
            let bytes = fs::read(local_path)?;
            if bytes.len() as u64 != entry.byte_size || sha256_bytes(&bytes) != entry.sha256 {
                return Err(CoreError::IntegrityMismatch);
            }
            if adapter.put_blob_if_missing(&entry.sha256, &entry.mime, &bytes)? {
                outcome.uploaded_blobs += 1;
            }
            uploaded_shas.insert(entry.sha256.clone());
        }

        let needs_publish = match remote_snapshot {
            Some(existing) => *existing != merged,
            None => !merged.works.is_empty(),
        };
        if !needs_publish {
            final_merged = Some(merged);
            break;
        }
        let expected = match &remote {
            Some((revision, _)) => ExpectedRevision::Exact(revision.clone()),
            None => ExpectedRevision::Missing,
        };
        match adapter.write_index(&expected, &merged) {
            Ok(_) => {
                outcome.index_updated = true;
                final_merged = Some(merged);
                break;
            }
            Err(CoreError::PreconditionFailed) => continue,
            Err(error) => return Err(error),
        }
    }

    let merged = final_merged.ok_or(CoreError::PreconditionFailed)?;
    let Some(data_dir) = store.data_dir() else {
        return Ok(outcome);
    };
    let covers_dir = data_dir.join("covers");

    for (work_id, entry) in &merged.works {
        let local_work: Option<(Option<String>, Option<String>)> = store
            .conn
            .query_row(
                "SELECT cover_path, cover_sha256 FROM works WHERE work_id = ?1",
                [work_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((current_path, current_sha)) = local_work else {
            continue;
        };
        let already_up_to_date = current_sha.as_deref() == Some(entry.sha256.as_str())
            && current_path.as_deref().is_some_and(|p| Path::new(p).is_file());
        if already_up_to_date {
            continue;
        }

        // Reuse an already-cached content-addressed file on disk before hitting remote storage.
        let ext = cover_extension_for_mime(&entry.mime).ok_or(CoreError::InvalidSnapshot)?;
        let cached_file = covers_dir.join(format!("{}.{ext}", entry.sha256));
        if cached_file.is_file()
            && sha256_file(&cached_file)
                .is_ok_and(|(hash, size)| hash == entry.sha256 && size == entry.byte_size)
        {
            let bytes = fs::read(&cached_file)?;
            if store.apply_synced_cover(work_id, &bytes, &entry.mime, &entry.updated_at)? {
                outcome.cached_works += 1;
            }
            continue;
        }

        let Some(bytes) = adapter.read_blob(&entry.sha256, &entry.mime)? else {
            continue;
        };
        if bytes.len() > MAX_COVER_BYTES
            || bytes.len() as u64 != entry.byte_size
            || sha256_bytes(&bytes) != entry.sha256
        {
            return Err(CoreError::IntegrityMismatch);
        }
        if store.apply_synced_cover(work_id, &bytes, &entry.mime, &entry.updated_at)? {
            outcome.downloaded_blobs += 1;
            outcome.cached_works += 1;
        }
    }

    Ok(outcome)
}
