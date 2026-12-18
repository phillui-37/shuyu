use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{digest, ExpectedRevision, SyncRevision};
use crate::file_lock::try_lock_exclusive;
use crate::types::DebugFeedbackRecord;
use crate::webdav::{is_strong_etag, safe_relative, WebDavClient};
use crate::{CoreError, ReaderStore};

pub const DEBUG_FEEDBACK_SUBDIR: &str = "dev-checks";
pub const DEBUG_FEEDBACK_FILENAME: &str = "feedback-v1.json";
const MAX_CAS_ATTEMPTS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DebugFeedbackSnapshot {
    pub schema_version: u32,
    #[serde(default)]
    pub items: Vec<DebugFeedbackRecord>,
}

impl Default for DebugFeedbackSnapshot {
    fn default() -> Self {
        Self {
            schema_version: 1,
            items: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebugFeedbackSyncOutcome {
    pub remote_path: String,
    pub revision: Option<SyncRevision>,
    pub synced_at: String,
    pub uploaded: bool,
    pub items: Vec<DebugFeedbackRecord>,
}

pub fn debug_feedback_webdav_href(sync_href: &str) -> Result<String, CoreError> {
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
                "{}/{DEBUG_FEEDBACK_SUBDIR}/{DEBUG_FEEDBACK_FILENAME}",
                parent.trim_end_matches('/')
            )
        }
        _ => format!("{DEBUG_FEEDBACK_SUBDIR}/{DEBUG_FEEDBACK_FILENAME}"),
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

pub(crate) fn is_newer_feedback(
    candidate: &DebugFeedbackRecord,
    current: &DebugFeedbackRecord,
) -> bool {
    match compare_iso_timestamps(&candidate.updated_at, &current.updated_at) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => match (candidate.deleted_at.is_some(), current.deleted_at.is_some()) {
            (true, false) => true,
            (false, true) => false,
            _ => (candidate.text.as_str(), candidate.created_at.as_str())
                > (current.text.as_str(), current.created_at.as_str()),
        },
    }
}

impl DebugFeedbackSnapshot {
    pub fn from_records(mut items: Vec<DebugFeedbackRecord>) -> Self {
        items.sort_by(|a, b| a.id.cmp(&b.id));
        Self {
            schema_version: 1,
            items,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn canonical_bytes(&self) -> Result<Vec<u8>, CoreError> {
        let normalized = Self::from_records(self.items.clone());
        Ok(serde_json::to_vec(&normalized)?)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, CoreError> {
        let snapshot: Self = serde_json::from_slice(bytes)?;
        if snapshot.schema_version != 1 {
            return Err(CoreError::InvalidSnapshot);
        }
        Ok(Self::from_records(snapshot.items))
    }
}

pub fn merge_debug_feedback(
    local: &DebugFeedbackSnapshot,
    remote: Option<&DebugFeedbackSnapshot>,
) -> DebugFeedbackSnapshot {
    let mut merged: BTreeMap<String, DebugFeedbackRecord> = BTreeMap::new();
    for item in remote
        .into_iter()
        .flat_map(|snap| snap.items.iter())
        .chain(local.items.iter())
    {
        if item.id.trim().is_empty() {
            continue;
        }
        match merged.get(&item.id) {
            Some(existing) if !is_newer_feedback(item, existing) => {}
            _ => {
                merged.insert(item.id.clone(), item.clone());
            }
        }
    }
    DebugFeedbackSnapshot::from_records(merged.into_values().collect())
}

pub trait DebugFeedbackSyncAdapter {
    fn remote_path(&self) -> String;
    fn read(&self) -> Result<Option<(SyncRevision, DebugFeedbackSnapshot)>, CoreError>;
    fn compare_and_swap(
        &self,
        expected: &ExpectedRevision,
        snapshot: &DebugFeedbackSnapshot,
    ) -> Result<SyncRevision, CoreError>;
}

pub struct WebDavDebugFeedbackAdapter {
    client: WebDavClient,
    href: String,
}

impl WebDavDebugFeedbackAdapter {
    pub fn new(client: WebDavClient) -> Result<Self, CoreError> {
        let href = debug_feedback_webdav_href(client.sync_href())?;
        Ok(Self { client, href })
    }
}

impl DebugFeedbackSyncAdapter for WebDavDebugFeedbackAdapter {
    fn remote_path(&self) -> String {
        self.href.clone()
    }

    fn read(&self) -> Result<Option<(SyncRevision, DebugFeedbackSnapshot)>, CoreError> {
        let Some((bytes, etag)) = self.client.get_bytes(&self.href)? else {
            return Ok(None);
        };
        let revision = etag
            .filter(|etag| is_strong_etag(etag))
            .ok_or(CoreError::WeakValidator)?;
        Ok(Some((revision, DebugFeedbackSnapshot::from_bytes(&bytes)?)))
    }

    fn compare_and_swap(
        &self,
        expected: &ExpectedRevision,
        snapshot: &DebugFeedbackSnapshot,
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

struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub struct DirectoryDebugFeedbackAdapter {
    directory: PathBuf,
}

impl DirectoryDebugFeedbackAdapter {
    pub fn new(sync_directory: impl AsRef<Path>) -> Self {
        Self {
            directory: sync_directory.as_ref().join(DEBUG_FEEDBACK_SUBDIR),
        }
    }

    fn file_path(&self) -> PathBuf {
        self.directory.join(DEBUG_FEEDBACK_FILENAME)
    }

    fn lock(&self) -> Result<File, CoreError> {
        let path = self.directory.join(".feedback.lock");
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

impl DebugFeedbackSyncAdapter for DirectoryDebugFeedbackAdapter {
    fn remote_path(&self) -> String {
        self.file_path().to_string_lossy().into_owned()
    }

    fn read(&self) -> Result<Option<(SyncRevision, DebugFeedbackSnapshot)>, CoreError> {
        let bytes = match fs::read(self.file_path()) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let snapshot = DebugFeedbackSnapshot::from_bytes(&bytes)?;
        let revision = format!("\"{}\"", digest(&snapshot.canonical_bytes()?));
        Ok(Some((revision, snapshot)))
    }

    fn compare_and_swap(
        &self,
        expected: &ExpectedRevision,
        snapshot: &DebugFeedbackSnapshot,
    ) -> Result<SyncRevision, CoreError> {
        let bytes = snapshot.canonical_bytes()?;
        fs::create_dir_all(&self.directory)?;
        let _lock = self.lock()?;
        match (expected, self.read()?) {
            (ExpectedRevision::Missing, None) => {}
            (ExpectedRevision::Exact(expected), Some((current_rev, _)))
                if *expected == current_rev => {}
            _ => return Err(CoreError::PreconditionFailed),
        }
        let part = RemoveOnDrop(self.directory.join(format!(".{}.part", Uuid::new_v4())));
        let mut file = File::create(&part.0)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&part.0, self.file_path())?;
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(format!("\"{}\"", digest(&bytes)))
    }
}

pub fn sync_debug_feedback_with_adapter(
    store: &ReaderStore,
    adapter: &dyn DebugFeedbackSyncAdapter,
) -> Result<DebugFeedbackSyncOutcome, CoreError> {
    let remote_path = adapter.remote_path();
    for attempt in 0..MAX_CAS_ATTEMPTS {
        let remote = adapter.read()?;
        let local = DebugFeedbackSnapshot::from_records(store.list_debug_feedback_all()?);
        let merged = merge_debug_feedback(&local, remote.as_ref().map(|(_, snap)| snap));
        let merged_bytes = merged.canonical_bytes()?;

        if remote.is_none() && merged.is_empty() {
            return Ok(DebugFeedbackSyncOutcome {
                remote_path,
                revision: None,
                synced_at: Utc::now().to_rfc3339(),
                uploaded: false,
                items: Vec::new(),
            });
        }

        if let Some((remote_rev, remote_snap)) = &remote {
            if remote_snap.canonical_bytes()? == merged_bytes {
                let items = store.apply_debug_feedback(&merged.items)?;
                return Ok(DebugFeedbackSyncOutcome {
                    remote_path,
                    revision: Some(remote_rev.clone()),
                    synced_at: Utc::now().to_rfc3339(),
                    uploaded: false,
                    items,
                });
            }
        }

        let expected = match &remote {
            None => ExpectedRevision::Missing,
            Some((rev, _)) => ExpectedRevision::Exact(rev.clone()),
        };

        match adapter.compare_and_swap(&expected, &merged) {
            Ok(revision) => {
                let items = store.apply_debug_feedback(&merged.items)?;
                return Ok(DebugFeedbackSyncOutcome {
                    remote_path,
                    revision: Some(revision),
                    synced_at: Utc::now().to_rfc3339(),
                    uploaded: true,
                    items,
                });
            }
            Err(CoreError::PreconditionFailed) if attempt + 1 < MAX_CAS_ATTEMPTS => continue,
            Err(error) => return Err(error),
        }
    }
    Err(CoreError::PreconditionFailed)
}
