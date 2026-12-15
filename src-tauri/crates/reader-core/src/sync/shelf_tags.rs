use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use rusqlite::{params, Transaction};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{digest, ExpectedRevision, SyncRevision};
use crate::file_lock::try_lock_exclusive;
use crate::store::{
    deterministic_tag_id, link_unlinked_work_series_tx, normalize_shelf_tags, now_utc_iso,
    tag_link_key, trim_key,
};
use crate::webdav::{is_strong_etag, safe_relative, WebDavClient};
use crate::{CoreError, ReaderStore};

pub const SHELF_TAGS_SUBDIR: &str = "shelf-tags";
pub const SHELF_TAGS_FILENAME: &str = "tags-v1.json";
const MAX_CAS_ATTEMPTS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncSeriesRecord {
    pub name: String,
    pub updated_at: String,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncWorkSeriesRecord {
    pub series_id: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncTagRecord {
    pub name: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncTagLinkRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_id: Option<String>,
    pub tag_id: String,
    pub updated_at: String,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShelfTagsSnapshot {
    pub schema_version: u32,
    #[serde(default)]
    pub series: BTreeMap<String, SyncSeriesRecord>,
    #[serde(default)]
    pub work_series: BTreeMap<String, SyncWorkSeriesRecord>,
    #[serde(default)]
    pub tags: BTreeMap<String, SyncTagRecord>,
    #[serde(default)]
    pub links: BTreeMap<String, SyncTagLinkRecord>,
}

impl Default for ShelfTagsSnapshot {
    fn default() -> Self {
        Self {
            schema_version: 1,
            series: BTreeMap::new(),
            work_series: BTreeMap::new(),
            tags: BTreeMap::new(),
            links: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShelfTagsSyncOutcome {
    pub remote_path: String,
    pub revision: Option<SyncRevision>,
    pub uploaded: bool,
}

impl ShelfTagsSnapshot {
    pub fn is_empty(&self) -> bool {
        self.series.is_empty()
            && self.work_series.is_empty()
            && self.tags.is_empty()
            && self.links.is_empty()
    }

    pub fn validate(&self) -> Result<(), CoreError> {
        if self.schema_version != 1 {
            return Err(CoreError::InvalidSnapshot);
        }
        for (sid, entry) in &self.series {
            if trim_key(sid).is_empty() || entry.updated_at.trim().is_empty() {
                return Err(CoreError::InvalidSnapshot);
            }
            if !entry.deleted && trim_key(&entry.name).is_empty() {
                return Err(CoreError::InvalidSnapshot);
            }
        }
        for (wid, entry) in &self.work_series {
            if trim_key(wid).is_empty() || entry.updated_at.trim().is_empty() {
                return Err(CoreError::InvalidSnapshot);
            }
        }
        for (tid, entry) in &self.tags {
            let norm = normalize_shelf_tags(&[entry.name.clone()]);
            if trim_key(tid).is_empty()
                || entry.updated_at.trim().is_empty()
                || norm.len() != 1
                || norm[0] != entry.name
            {
                return Err(CoreError::InvalidSnapshot);
            }
        }
        for (key, link) in &self.links {
            if trim_key(key).is_empty()
                || trim_key(&link.tag_id).is_empty()
                || link.updated_at.trim().is_empty()
            {
                return Err(CoreError::InvalidSnapshot);
            }
            if link.series_id.is_some() == link.work_id.is_some() {
                return Err(CoreError::InvalidSnapshot);
            }
            if let Some(sid) = link.series_id.as_deref() {
                if trim_key(sid).is_empty() {
                    return Err(CoreError::InvalidSnapshot);
                }
            }
            if let Some(wid) = link.work_id.as_deref() {
                if trim_key(wid).is_empty() {
                    return Err(CoreError::InvalidSnapshot);
                }
            }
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

pub fn shelf_tags_webdav_href(sync_href: &str) -> Result<String, CoreError> {
    if !safe_relative(sync_href) {
        return Err(CoreError::InvalidDavPath);
    }
    let trimmed = sync_href.trim_start_matches('/');
    if trimmed.is_empty() || trimmed.ends_with('/') {
        return Err(CoreError::InvalidDavPath);
    }
    let href = match trimmed.rsplit_once('/') {
        Some((parent, _)) if !parent.trim_end_matches('/').is_empty() => {
            format!(
                "{}/{SHELF_TAGS_SUBDIR}/{SHELF_TAGS_FILENAME}",
                parent.trim_end_matches('/')
            )
        }
        _ => format!("{SHELF_TAGS_SUBDIR}/{SHELF_TAGS_FILENAME}"),
    };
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

fn is_newer_series(candidate: &SyncSeriesRecord, existing: &SyncSeriesRecord) -> bool {
    match compare_iso_timestamps(&candidate.updated_at, &existing.updated_at) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => {
            (!candidate.deleted, candidate.name.as_str())
                > (!existing.deleted, existing.name.as_str())
        }
    }
}

fn is_newer_work_series(candidate: &SyncWorkSeriesRecord, existing: &SyncWorkSeriesRecord) -> bool {
    match compare_iso_timestamps(&candidate.updated_at, &existing.updated_at) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => candidate.series_id.as_deref() > existing.series_id.as_deref(),
    }
}

fn is_newer_tag(candidate: &SyncTagRecord, existing: &SyncTagRecord) -> bool {
    match compare_iso_timestamps(&candidate.updated_at, &existing.updated_at) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => candidate.name.as_str() > existing.name.as_str(),
    }
}

fn is_newer_link(candidate: &SyncTagLinkRecord, existing: &SyncTagLinkRecord) -> bool {
    match compare_iso_timestamps(&candidate.updated_at, &existing.updated_at) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => candidate.deleted && !existing.deleted,
    }
}

fn resolve_alias<'a>(id: &'a str, aliases: &'a BTreeMap<String, String>) -> &'a str {
    let mut current = id;
    for _ in 0..8 {
        match aliases.get(current) {
            Some(next) if next != current => current = next.as_str(),
            _ => break,
        }
    }
    current
}

pub fn merge_shelf_tags(
    local: &ShelfTagsSnapshot,
    remote: &ShelfTagsSnapshot,
    work_aliases: &BTreeMap<String, String>,
) -> ShelfTagsSnapshot {
    let mut merged = ShelfTagsSnapshot::default();

    // 1. Canonicalize tag IDs by normalized tag name so concurrent offline creations unify.
    let mut tag_id_map = HashMap::<String, String>::new();
    for (tid, rec) in local.tags.iter().chain(&remote.tags) {
        let norm = normalize_shelf_tags(&[rec.name.clone()]);
        let Some(name) = norm.into_iter().next() else {
            continue;
        };
        let canonical_tid = deterministic_tag_id(&name);
        tag_id_map.insert(tid.clone(), canonical_tid.clone());
        let entry = SyncTagRecord {
            name,
            updated_at: rec.updated_at.clone(),
        };
        match merged.tags.get(&canonical_tid) {
            Some(existing) if !is_newer_tag(&entry, existing) => {}
            _ => {
                merged.tags.insert(canonical_tid, entry);
            }
        }
    }

    // 2. Merge series LWW by series_id.
    for (sid, rec) in local.series.iter().chain(&remote.series) {
        let entry = SyncSeriesRecord {
            name: trim_key(&rec.name).to_string(),
            updated_at: rec.updated_at.clone(),
            deleted: rec.deleted,
        };
        match merged.series.get(sid) {
            Some(existing) if !is_newer_series(&entry, existing) => {}
            _ => {
                merged.series.insert(sid.clone(), entry);
            }
        }
    }

    // 3. Unify distinct live series that ended up with the exact same normalized name.
    let mut winner_by_name = HashMap::<String, String>::new();
    for (sid, rec) in &merged.series {
        if rec.deleted || rec.name.is_empty() {
            continue;
        }
        match winner_by_name.get(&rec.name) {
            Some(existing_sid) => {
                let existing = &merged.series[existing_sid];
                let candidate_wins = match compare_iso_timestamps(&rec.updated_at, &existing.updated_at) {
                    Ordering::Greater => true,
                    Ordering::Less => false,
                    Ordering::Equal => sid < existing_sid,
                };
                if candidate_wins {
                    winner_by_name.insert(rec.name.clone(), sid.clone());
                }
            }
            None => {
                winner_by_name.insert(rec.name.clone(), sid.clone());
            }
        }
    }
    let mut series_id_map = HashMap::<String, String>::new();
    for (sid, rec) in &merged.series {
        if rec.deleted || rec.name.is_empty() {
            continue;
        }
        if let Some(winner) = winner_by_name.get(&rec.name) {
            if winner != sid {
                series_id_map.insert(sid.clone(), winner.clone());
            }
        }
    }
    for (loser, winner) in &series_id_map {
        let updated_at = merged
            .series
            .get(winner)
            .map(|rec| rec.updated_at.clone())
            .unwrap_or_else(now_utc_iso);
        merged.series.insert(
            loser.clone(),
            SyncSeriesRecord {
                name: String::new(),
                updated_at,
                deleted: true,
            },
        );
    }

    let map_series = |sid: &str| -> String {
        series_id_map
            .get(sid)
            .cloned()
            .unwrap_or_else(|| sid.to_string())
    };
    let map_tag = |tid: &str| -> String {
        tag_id_map
            .get(tid)
            .cloned()
            .unwrap_or_else(|| tid.to_string())
    };

    // 4. Merge work -> series_id assignments with alias & series unification remapping.
    for (wid, rec) in local.work_series.iter().chain(&remote.work_series) {
        let canonical_wid = resolve_alias(wid, work_aliases).to_string();
        let mapped_sid = rec.series_id.as_deref().map(map_series);
        let entry = SyncWorkSeriesRecord {
            series_id: mapped_sid,
            updated_at: rec.updated_at.clone(),
        };
        match merged.work_series.get(&canonical_wid) {
            Some(existing) if !is_newer_work_series(&entry, existing) => {}
            _ => {
                merged.work_series.insert(canonical_wid, entry);
            }
        }
    }

    // 5. Merge tag links LWW with remapped series_id, work_id, and tag_id.
    for link in local.links.values().chain(remote.links.values()) {
        let mapped_tag_id = map_tag(&link.tag_id);
        if !merged.tags.contains_key(&mapped_tag_id) {
            continue;
        }
        let mapped_series_id = link.series_id.as_deref().map(map_series);
        let mapped_work_id = link
            .work_id
            .as_deref()
            .map(|wid| resolve_alias(wid, work_aliases).to_string());
        if mapped_series_id.is_some() == mapped_work_id.is_some() {
            continue;
        }
        if let Some(ref sid) = mapped_series_id {
            if merged.series.get(sid).is_some_and(|s| s.deleted) {
                continue;
            }
        }
        let key = tag_link_key(
            mapped_series_id.as_deref(),
            mapped_work_id.as_deref(),
            &mapped_tag_id,
        );
        let entry = SyncTagLinkRecord {
            series_id: mapped_series_id,
            work_id: mapped_work_id,
            tag_id: mapped_tag_id,
            updated_at: link.updated_at.clone(),
            deleted: link.deleted,
        };
        match merged.links.get(&key) {
            Some(existing) if !is_newer_link(&entry, existing) => {}
            _ => {
                merged.links.insert(key, entry);
            }
        }
    }

    merged
}

pub trait ShelfTagsSyncAdapter {
    fn remote_path(&self) -> String;
    fn read(&self) -> Result<Option<(SyncRevision, ShelfTagsSnapshot)>, CoreError>;
    fn compare_and_swap(
        &self,
        expected: &ExpectedRevision,
        snapshot: &ShelfTagsSnapshot,
    ) -> Result<SyncRevision, CoreError>;
}

pub struct DirectoryShelfTagsSyncAdapter {
    path: PathBuf,
    lock_path: PathBuf,
}

impl DirectoryShelfTagsSyncAdapter {
    pub fn new(sync_dir: impl Into<PathBuf>) -> Self {
        let dir = sync_dir.into().join(SHELF_TAGS_SUBDIR);
        Self {
            path: dir.join(SHELF_TAGS_FILENAME),
            lock_path: dir.join(".shelf-tags.lock"),
        }
    }

    fn lock(&self) -> Result<File, CoreError> {
        if let Some(parent) = self.lock_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&self.lock_path)?;
        for attempt in 0..40 {
            match try_lock_exclusive(&file) {
                Ok(()) => return Ok(file),
                Err(_) if attempt < 39 => thread::sleep(Duration::from_millis(10)),
                Err(_) => return Err(CoreError::PreconditionFailed),
            }
        }
        Err(CoreError::PreconditionFailed)
    }

    fn read_unlocked(&self) -> Result<Option<(SyncRevision, ShelfTagsSnapshot)>, CoreError> {
        match fs::read(&self.path) {
            Ok(bytes) => {
                let snapshot = ShelfTagsSnapshot::from_bytes(&bytes)?;
                Ok(Some((digest(&bytes), snapshot)))
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }
}

impl ShelfTagsSyncAdapter for DirectoryShelfTagsSyncAdapter {
    fn remote_path(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }

    fn read(&self) -> Result<Option<(SyncRevision, ShelfTagsSnapshot)>, CoreError> {
        let _guard = self.lock()?;
        self.read_unlocked()
    }

    fn compare_and_swap(
        &self,
        expected: &ExpectedRevision,
        snapshot: &ShelfTagsSnapshot,
    ) -> Result<SyncRevision, CoreError> {
        let _guard = self.lock()?;
        let current = self.read_unlocked()?;
        match (expected, current) {
            (ExpectedRevision::Missing, None) => {}
            (ExpectedRevision::Exact(rev), Some((cur_rev, _))) if *rev == cur_rev => {}
            _ => return Err(CoreError::PreconditionFailed),
        }
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = snapshot.canonical_bytes()?;
        let revision = digest(&bytes);
        let temp = self.path.with_extension(format!("tmp-{}", Uuid::new_v4()));
        {
            let mut file = File::create(&temp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        if self.path.exists() {
            let _ = fs::remove_file(&self.path);
        }
        fs::rename(&temp, &self.path)?;
        Ok(revision)
    }
}

pub struct WebDavShelfTagsSyncAdapter {
    client: WebDavClient,
    href: String,
}

impl WebDavShelfTagsSyncAdapter {
    pub fn new(client: WebDavClient) -> Result<Self, CoreError> {
        let href = shelf_tags_webdav_href(client.sync_href())?;
        Ok(Self { client, href })
    }
}

impl ShelfTagsSyncAdapter for WebDavShelfTagsSyncAdapter {
    fn remote_path(&self) -> String {
        self.href.clone()
    }

    fn read(&self) -> Result<Option<(SyncRevision, ShelfTagsSnapshot)>, CoreError> {
        match self.client.get_bytes(&self.href)? {
            None => Ok(None),
            Some((bytes, etag)) => {
                let Some(etag) = etag.filter(|value| is_strong_etag(value)) else {
                    return Err(CoreError::WeakValidator);
                };
                let snapshot = ShelfTagsSnapshot::from_bytes(&bytes)?;
                Ok(Some((etag, snapshot)))
            }
        }
    }

    fn compare_and_swap(
        &self,
        expected: &ExpectedRevision,
        snapshot: &ShelfTagsSnapshot,
    ) -> Result<SyncRevision, CoreError> {
        let bytes = snapshot.canonical_bytes()?;
        let failure = match self.client.put_bytes_conditional(&self.href, &bytes, expected) {
            Ok(Some(etag)) if is_strong_etag(&etag) => return Ok(etag),
            Ok(Some(_)) => return Err(CoreError::WeakValidator),
            Ok(None) => CoreError::Network,
            Err(error @ CoreError::Network) => error,
            Err(error) => return Err(error),
        };
        if let Some((revision, remote)) = self.read()? {
            if digest(&remote.canonical_bytes()?) == digest(&bytes) {
                return Ok(revision);
            }
        }
        Err(failure)
    }
}

fn load_work_aliases(
    store: &ReaderStore,
    target_id: &str,
) -> Result<BTreeMap<String, String>, CoreError> {
    let mut map = BTreeMap::new();
    let mut stmt = store.conn.prepare(
        "SELECT alias_id, canonical_id FROM sync_aliases WHERE target_id = ?1 AND kind = 'work'",
    )?;
    let mut rows = stmt.query([target_id])?;
    while let Some(row) = rows.next()? {
        map.insert(row.get::<_, String>(0)?, row.get::<_, String>(1)?);
    }
    Ok(map)
}

fn capture_local_shelf_tags(store: &ReaderStore) -> Result<ShelfTagsSnapshot, CoreError> {
    let mut snap = ShelfTagsSnapshot::default();
    {
        let mut stmt = store
            .conn
            .prepare("SELECT series_id, name, updated_at FROM series")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            snap.series.insert(
                row.get(0)?,
                SyncSeriesRecord {
                    name: row.get(1)?,
                    updated_at: row.get(2)?,
                    deleted: false,
                },
            );
        }
    }
    {
        let mut stmt = store
            .conn
            .prepare("SELECT series_id, updated_at FROM series_tombstones")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let sid: String = row.get(0)?;
            let updated_at: String = row.get(1)?;
            snap.series.entry(sid).or_insert(SyncSeriesRecord {
                name: String::new(),
                updated_at,
                deleted: true,
            });
        }
    }
    {
        let mut stmt = store.conn.prepare(
            "SELECT work_id, series_id, COALESCE(series_updated_at, updated_at) FROM works",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let wid: String = row.get(0)?;
            let sid: Option<String> = row.get(1)?;
            let updated_at: String = row.get(2)?;
            if sid.is_some() {
                snap.work_series.insert(
                    wid,
                    SyncWorkSeriesRecord {
                        series_id: sid,
                        updated_at,
                    },
                );
            } else {
                // Only record explicit series clear if series_updated_at was set.
                let explicit: Option<String> = store.conn.query_row(
                    "SELECT series_updated_at FROM works WHERE work_id = ?1",
                    [&wid],
                    |r| r.get(0),
                )?;
                if let Some(ts) = explicit {
                    snap.work_series.insert(
                        wid,
                        SyncWorkSeriesRecord {
                            series_id: None,
                            updated_at: ts,
                        },
                    );
                }
            }
        }
    }
    {
        let mut stmt = store
            .conn
            .prepare("SELECT tag_id, name, updated_at FROM tags")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            snap.tags.insert(
                row.get(0)?,
                SyncTagRecord {
                    name: row.get(1)?,
                    updated_at: row.get(2)?,
                },
            );
        }
    }
    {
        let mut stmt = store.conn.prepare(
            "SELECT link_key, series_id, work_id, tag_id, updated_at, deleted FROM shelf_tag_links",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            snap.links.insert(
                row.get(0)?,
                SyncTagLinkRecord {
                    series_id: row.get(1)?,
                    work_id: row.get(2)?,
                    tag_id: row.get(3)?,
                    updated_at: row.get(4)?,
                    deleted: row.get::<_, i64>(5)? != 0,
                },
            );
        }
    }
    Ok(snap)
}

fn apply_merged_shelf_tags(
    store: &ReaderStore,
    merged: &ShelfTagsSnapshot,
) -> Result<(), CoreError> {
    let tx = Transaction::new_unchecked(&store.conn, rusqlite::TransactionBehavior::Immediate)?;
    for (tid, rec) in &merged.tags {
        tx.execute(
            "INSERT INTO tags(tag_id, name, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(name) DO UPDATE SET updated_at = CASE
                 WHEN excluded.updated_at > tags.updated_at THEN excluded.updated_at
                 ELSE tags.updated_at
             END",
            params![tid, rec.name, rec.updated_at],
        )?;
    }

    // Build actual local tag_id lookup by name in case a pre-existing tag had a different ID.
    let mut local_tag_id_by_name = HashMap::<String, String>::new();
    {
        let mut stmt = tx.prepare("SELECT tag_id, name FROM tags")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            local_tag_id_by_name.insert(row.get::<_, String>(1)?, row.get::<_, String>(0)?);
        }
    }

    for (sid, rec) in &merged.series {
        if rec.deleted {
            tx.execute(
                "INSERT OR REPLACE INTO series_tombstones(series_id, updated_at) VALUES (?1, ?2)",
                params![sid, rec.updated_at],
            )?;
        } else {
            tx.execute(
                "INSERT INTO series(series_id, name, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(series_id) DO UPDATE SET
                     name = excluded.name,
                     updated_at = excluded.updated_at",
                params![sid, rec.name, rec.updated_at],
            )?;
            tx.execute("DELETE FROM series_tombstones WHERE series_id = ?1", [sid])?;
        }
    }

    for (wid, rec) in &merged.work_series {
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM works WHERE work_id = ?1)",
            [wid],
            |row| row.get(0),
        )?;
        if !exists {
            continue;
        }
        if let Some(ref sid) = rec.series_id {
            if let Some(series_rec) = merged.series.get(sid).filter(|s| !s.deleted) {
                tx.execute(
                    "UPDATE works
                     SET series_id = ?1, series_name = ?2, series_updated_at = ?3
                     WHERE work_id = ?4",
                    params![sid, series_rec.name, rec.updated_at, wid],
                )?;
                continue;
            }
        }
        tx.execute(
            "UPDATE works SET series_id = NULL, series_name = NULL, series_updated_at = ?1 WHERE work_id = ?2",
            params![rec.updated_at, wid],
        )?;
    }

    // Ensure every work pointing to a live series mirrors its latest series name.
    tx.execute(
        "UPDATE works
         SET series_name = (SELECT name FROM series WHERE series.series_id = works.series_id)
         WHERE series_id IS NOT NULL
           AND EXISTS (SELECT 1 FROM series WHERE series.series_id = works.series_id)",
        [],
    )?;

    for (sid, rec) in &merged.series {
        if rec.deleted {
            let count: i64 = tx.query_row(
                "SELECT COUNT(*) FROM works WHERE series_id = ?1",
                [sid],
                |row| row.get(0),
            )?;
            if count == 0 {
                tx.execute("DELETE FROM series WHERE series_id = ?1", [sid])?;
            }
        }
    }

    for link in merged.links.values() {
        let Some(tag_rec) = merged.tags.get(&link.tag_id) else {
            continue;
        };
        let Some(local_tag_id) = local_tag_id_by_name.get(&tag_rec.name) else {
            continue;
        };
        if let Some(ref sid) = link.series_id {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM series WHERE series_id = ?1)",
                [sid],
                |row| row.get(0),
            )?;
            if !exists {
                continue;
            }
        }
        if let Some(ref wid) = link.work_id {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM works WHERE work_id = ?1)",
                [wid],
                |row| row.get(0),
            )?;
            if !exists {
                continue;
            }
        }
        let key = tag_link_key(
            link.series_id.as_deref(),
            link.work_id.as_deref(),
            local_tag_id,
        );
        tx.execute(
            "INSERT INTO shelf_tag_links(link_key, series_id, work_id, tag_id, updated_at, deleted)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(link_key) DO UPDATE SET
                 updated_at = excluded.updated_at,
                 deleted = excluded.deleted",
            params![
                key,
                link.series_id,
                link.work_id,
                local_tag_id,
                link.updated_at,
                i64::from(link.deleted),
            ],
        )?;
    }

    let now = now_utc_iso();
    link_unlinked_work_series_tx(&tx, &now)?;
    tx.commit()?;
    Ok(())
}

pub fn sync_shelf_tags_with_adapter(
    store: &ReaderStore,
    target_id: &str,
    adapter: &dyn ShelfTagsSyncAdapter,
) -> Result<ShelfTagsSyncOutcome, CoreError> {
    let work_aliases = load_work_aliases(store, target_id)?;
    for attempt in 0..MAX_CAS_ATTEMPTS {
        let local = capture_local_shelf_tags(store)?;
        let remote_state = adapter.read()?;
        let (expected, remote) = match remote_state {
            Some((rev, snap)) => (ExpectedRevision::Exact(rev), Some(snap)),
            None => (ExpectedRevision::Missing, None),
        };
        let remote_ref = remote.as_ref().cloned().unwrap_or_default();
        let merged = merge_shelf_tags(&local, &remote_ref, &work_aliases);
        apply_merged_shelf_tags(store, &merged)?;

        if merged.is_empty() && remote.is_none() {
            return Ok(ShelfTagsSyncOutcome {
                remote_path: adapter.remote_path(),
                revision: None,
                uploaded: false,
            });
        }
        if remote.as_ref() == Some(&merged) {
            let rev = match expected {
                ExpectedRevision::Exact(rev) => Some(rev),
                ExpectedRevision::Missing => None,
            };
            return Ok(ShelfTagsSyncOutcome {
                remote_path: adapter.remote_path(),
                revision: rev,
                uploaded: false,
            });
        }

        match adapter.compare_and_swap(&expected, &merged) {
            Ok(rev) => {
                return Ok(ShelfTagsSyncOutcome {
                    remote_path: adapter.remote_path(),
                    revision: Some(rev),
                    uploaded: true,
                });
            }
            Err(CoreError::PreconditionFailed) if attempt + 1 < MAX_CAS_ATTEMPTS => continue,
            Err(err) => return Err(err),
        }
    }
    Err(CoreError::PreconditionFailed)
}
