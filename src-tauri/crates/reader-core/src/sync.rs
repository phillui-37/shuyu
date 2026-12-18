use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

use crate::types::{
    PageTurnDirection, ReaderFontFamily, ReaderHudMetric, ReaderSettings, ReadingDirection,
    SourcePosition, WorkStatus,
};
use crate::webdav::safe_relative;
use crate::CoreError;

mod coordinator;
pub mod feedback;
pub mod manual_checks;
mod merge;
mod projection;
pub mod directory;
pub mod shelf_tags;
pub mod thumbnails;
pub mod webdav;

pub use coordinator::{
    get_sync_state, resolve_sync_conflict, sync_with_adapter, upgrade_sync_schema_v2,
};
pub use directory::DirectorySyncAdapter;
pub use feedback::{
    debug_feedback_webdav_href, merge_debug_feedback, sync_debug_feedback_with_adapter,
    DebugFeedbackSnapshot, DebugFeedbackSyncAdapter, DebugFeedbackSyncOutcome,
    DirectoryDebugFeedbackAdapter, WebDavDebugFeedbackAdapter, DEBUG_FEEDBACK_FILENAME,
    DEBUG_FEEDBACK_SUBDIR,
};
pub use manual_checks::{
    manual_checks_webdav_href, merge_manual_checks, sync_manual_checks_with_adapter,
    DirectoryManualChecksAdapter, ManualChecksSnapshot, ManualChecksSyncAdapter,
    ManualChecksSyncOutcome, WebDavManualChecksAdapter, MANUAL_CHECKS_FILENAME,
    MANUAL_CHECKS_SUBDIR,
};
pub use merge::merge_snapshots;
pub use shelf_tags::{
    merge_shelf_tags, shelf_tags_webdav_href, sync_shelf_tags_with_adapter,
    DirectoryShelfTagsSyncAdapter, ShelfTagsSnapshot, ShelfTagsSyncAdapter, ShelfTagsSyncOutcome,
    SyncSeriesRecord, SyncTagLinkRecord, SyncTagRecord, SyncWorkSeriesRecord,
    WebDavShelfTagsSyncAdapter, SHELF_TAGS_FILENAME, SHELF_TAGS_SUBDIR,
};
pub use thumbnails::{
    merge_thumbnail_indices, sync_thumbnails_with_adapter, thumbnails_webdav_blob_href,
    thumbnails_webdav_dir_href, thumbnails_webdav_index_href, DirectoryThumbnailSyncAdapter,
    ThumbnailIndexEntry, ThumbnailIndexSnapshot, ThumbnailSyncAdapter, ThumbnailSyncOutcome,
    WebDavThumbnailSyncAdapter, THUMBNAILS_INDEX_FILENAME, THUMBNAILS_SUBDIR,
};
pub use webdav::WebDavSyncAdapter;

pub const SYNC_SCHEMA_VERSION_V1: u32 = 1;
pub const SYNC_SCHEMA_VERSION_V2: u32 = 2;

pub type SyncRevision = String;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpectedRevision {
    Missing,
    Exact(SyncRevision),
}

pub trait ProgressSyncAdapter {
    fn target_id(&self) -> &str;
    fn read(&self) -> Result<Option<VersionedSnapshot>, CoreError>;
    fn compare_and_swap(&self, expected: &ExpectedRevision, snapshot: &SyncSnapshot)
        -> Result<SyncRevision, CoreError>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct VersionedSnapshot {
    pub revision: SyncRevision,
    pub snapshot: SyncSnapshot,
}

fn default_true() -> bool {
    true
}

fn default_hud_metrics() -> Vec<ReaderHudMetric> {
    vec![ReaderHudMetric::Clock, ReaderHudMetric::ContinuousTime]
}

fn default_rest_reminder_minutes() -> u32 {
    45
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncReaderSettings {
    pub font_size: u32,
    pub font_family: ReaderFontFamily,
    #[serde(default = "default_true")]
    pub hud_enabled: bool,
    #[serde(default = "default_hud_metrics")]
    pub hud_metrics: Vec<ReaderHudMetric>,
    #[serde(default = "default_true")]
    pub reminders_enabled: bool,
    #[serde(default = "default_rest_reminder_minutes")]
    pub rest_reminder_minutes: u32,
    pub updated_at: String,
}

impl SyncReaderSettings {
    pub fn from_reader_settings(mut settings: ReaderSettings, updated_at: String) -> Self {
        settings.clamp();
        Self {
            font_size: settings.font_size,
            font_family: settings.font_family,
            hud_enabled: settings.hud_enabled,
            hud_metrics: settings.hud_metrics,
            reminders_enabled: settings.reminders_enabled,
            rest_reminder_minutes: settings.rest_reminder_minutes,
            updated_at,
        }
    }

    pub fn to_reader_settings(&self) -> ReaderSettings {
        let mut settings = ReaderSettings {
            font_size: self.font_size,
            font_family: self.font_family,
            hud_enabled: self.hud_enabled,
            hud_metrics: self.hud_metrics.clone(),
            reminders_enabled: self.reminders_enabled,
            rest_reminder_minutes: self.rest_reminder_minutes,
        };
        settings.clamp();
        settings
    }

    pub fn clamp(&mut self) {
        let normalized = self.to_reader_settings();
        self.font_size = normalized.font_size;
        self.font_family = normalized.font_family;
        self.hud_enabled = normalized.hud_enabled;
        self.hud_metrics = normalized.hud_metrics;
        self.reminders_enabled = normalized.reminders_enabled;
        self.rest_reminder_minutes = normalized.rest_reminder_minutes;
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncSnapshot {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ancestor_operation_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub device_seqs: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader_settings: Option<SyncReaderSettings>,
    pub works: BTreeMap<String, SyncWork>,
    pub editions: BTreeMap<String, SyncEdition>,
    pub sources: BTreeMap<String, SyncSource>,
    pub positions: BTreeMap<String, SourcePosition>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tombstones: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncWork {
    pub title: String,
    pub author: String,
    pub status: WorkStatus,
    pub series_name: Option<String>,
    pub volume_number: Option<String>,
    pub updated_at: String,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncEdition {
    pub work_id: String,
    pub label: String,
    pub updated_at: String,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncSource {
    pub identity_key: String,
    pub provider_id: String,
    pub edition_id: String,
    pub work_id: String,
    pub title: String,
    pub author: String,
    pub language: Option<String>,
    pub file_hash: Option<String>,
    pub file_size: Option<u64>,
    pub edition_label: Option<String>,
    pub detected_direction: Option<ReadingDirection>,
    pub direction_pref: ReadingDirection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_turn_direction: Option<PageTurnDirection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dav_href: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl Default for SyncSnapshot {
    fn default() -> Self {
        Self {
            schema_version: SYNC_SCHEMA_VERSION_V2,
            operation_id: None,
            ancestor_operation_ids: Vec::new(),
            device_seqs: BTreeMap::new(),
            reader_settings: None,
            works: BTreeMap::new(), editions: BTreeMap::new(),
            sources: BTreeMap::new(), positions: BTreeMap::new(), tombstones: BTreeMap::new(),
        }
    }
}

pub(crate) fn web_url(raw: &str) -> Option<String> {
    let mut url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    // The Cloud Reader book selector is portable. All other query data is local.
    let asin = (url.host_str() == Some("read.amazon.co.jp")).then(|| {
        url.query_pairs()
            .find(|(key, _)| key.eq_ignore_ascii_case("asin"))
            .map(|(_, value)| value.to_ascii_uppercase())
            .filter(|value| value.len() == 10 && value.bytes().all(|byte| byte.is_ascii_alphanumeric()))
    }).flatten();
    url.set_query(None);
    if let Some(asin) = asin {
        url.query_pairs_mut().append_pair("asin", &asin);
    }
    url.set_fragment(None);
    Some(url.into())
}

pub(crate) fn portable_identity(raw: &str) -> String {
    if let Some(isbn) = raw.strip_prefix("isbn:").or_else(|| raw.strip_prefix("urn:isbn:"))
        .filter(|id| id.bytes().all(|byte| byte.is_ascii_digit() || b"xX- ".contains(&byte)))
        .and_then(crate::local::validate_isbn)
    {
        return format!("isbn:{isbn}");
    }
    if (raw.starts_with("site:") && raw.split(':').count() == 3
            && raw.bytes().all(|ch| ch.is_ascii_alphanumeric() || b":-_.".contains(&ch)))
        || raw.strip_prefix("asin:").or_else(|| raw.strip_prefix("kindle-jp:"))
            .is_some_and(|id| id.len() == 10 && id.bytes().all(|ch| ch.is_ascii_alphanumeric()))
        || raw.strip_prefix("epub-id:").is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
        || raw.strip_prefix("pdf-id:").is_some_and(|id| !id.is_empty() && id.len() % 2 == 0
            && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
        || ["local-epub:sha256:", "local-pdf:sha256:", "local-txt:sha256:"]
            .into_iter().any(|prefix| raw.strip_prefix(prefix).is_some_and(|digest|
                matches!(digest.len(), 24 | 64) && digest.bytes().all(|byte| byte.is_ascii_hexdigit())))
    {
        raw.to_owned()
    } else {
        String::new()
    }
}

impl SyncSnapshot {
    pub(crate) fn sanitize(&mut self) {
        if self.schema_version == SYNC_SCHEMA_VERSION_V1 {
            self.reader_settings = None;
        } else if let Some(settings) = &mut self.reader_settings {
            settings.clamp();
        }
        for source in self.sources.values_mut() {
            source.identity_key = portable_identity(&source.identity_key);
            source.dav_href = source.dav_href.take().filter(|href| safe_relative(href))
                .map(|href| href.trim_start_matches('/').to_owned()).filter(|href| !href.is_empty());
            source.url = if source.provider_id.starts_with("local-") {
                None
            } else {
                source.url.as_deref().and_then(web_url)
            };
            if self.schema_version == SYNC_SCHEMA_VERSION_V1 {
                source.page_turn_direction = None;
            } else if source.page_turn_direction == Some(PageTurnDirection::Auto) {
                source.page_turn_direction = None;
            }
        }
        for (id, position) in &mut self.positions {
            position.chapter_id = position.chapter_id.take().and_then(|chapter| {
                let candidate = chapter.trim_start();
                let path = candidate.split(['?', '#']).next()?;
                if let Some((scheme, _)) = path.split_once(':') {
                    if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
                        return web_url(candidate);
                    }
                    if scheme.eq_ignore_ascii_case("file") || scheme.len() == 1
                        && scheme.as_bytes()[0].is_ascii_alphabetic()
                    {
                        return None;
                    }
                }
                let local_absolute = candidate.starts_with('/') && self.sources.get(id)
                    .is_some_and(|source| source.provider_id.starts_with("local-"));
                if local_absolute || candidate.starts_with("//") || candidate.starts_with('\\') {
                    None
                } else if path.len() == candidate.len() {
                    Some(chapter)
                } else {
                    Some(path.to_owned()).filter(|path| !path.is_empty())
                }
            });
            position.url = self.sources.get(id)
                .filter(|source| !source.provider_id.starts_with("local-"))
                .and_then(|_| position.url.as_deref().and_then(web_url));
        }
    }

    pub fn canonical_bytes(&self) -> Result<Vec<u8>, CoreError> {
        let mut snapshot = self.clone();
        snapshot.sanitize();
        snapshot.validate()?;
        snapshot.normalize_deletions();
        Ok(serde_json::to_vec(&snapshot)?)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, CoreError> {
        let mut snapshot: Self = serde_json::from_slice(bytes).map_err(|_| CoreError::InvalidSnapshot)?;
        snapshot.sanitize();
        snapshot.validate()?;
        snapshot.normalize_deletions();
        Ok(snapshot)
    }

    fn normalize_deletions(&mut self) {
        for (id, work) in &self.works {
            if work.deleted {
                self.tombstones.entry("work".into()).or_default().insert(id.clone());
            }
        }
        self.works.retain(|_, work| !work.deleted);
        for (id, edition) in &self.editions {
            if edition.deleted {
                self.tombstones.entry("edition".into()).or_default().insert(id.clone());
            }
        }
        self.editions.retain(|_, edition| !edition.deleted);
    }

    fn validate(&self) -> Result<(), CoreError> {
        if !matches!(self.schema_version, SYNC_SCHEMA_VERSION_V1 | SYNC_SCHEMA_VERSION_V2)
            || self.editions.values().any(|edition| !edition.deleted
                && !self.works.get(&edition.work_id).is_some_and(|work| !work.deleted))
            || self.sources.values().any(|source|
                !self.editions.get(&source.edition_id).is_some_and(|edition|
                    !edition.deleted && edition.work_id == source.work_id))
            || self.positions.keys().any(|id| !self.sources.contains_key(id))
            || self.tombstones.keys().any(|kind| !matches!(kind.as_str(), "work" | "edition" | "source" | "position"))
        {
            return Err(CoreError::InvalidSnapshot);
        }
        Ok(())
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictChoice {
    Local,
    Remote,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncConflictRecord {
    pub conflict_id: String,
    pub target_id: String,
    pub entity_key: String,
    pub entity_kind: String,
    pub field: String,
    pub label: String,
    pub base: Option<Value>,
    pub local: Value,
    pub remote: Value,
    pub revision: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncAlias {
    pub kind: String,
    pub alias_id: String,
    pub canonical_id: String,
}

#[derive(Debug, Clone)]
pub struct MergePlan {
    pub snapshot: SyncSnapshot,
    pub conflicts: Vec<SyncConflictRecord>,
    pub aliases: Vec<SyncAlias>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncOutcome {
    pub status: String,
    pub conflicts: Vec<SyncConflictRecord>,
    pub revision: Option<SyncRevision>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStateSummary {
    pub pending_changes_count: usize,
    pub offline: bool,
    pub last_synced_at: Option<String>,
    pub last_revision: Option<SyncRevision>,
    pub conflicts: Vec<SyncConflictRecord>,
    #[serde(default = "default_sync_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub baseline_schema_version: Option<u32>,
    #[serde(default)]
    pub needs_v2_migration: bool,
    #[serde(default)]
    pub last_backup_path: Option<String>,
}

fn default_sync_schema_version() -> u32 {
    SYNC_SCHEMA_VERSION_V2
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeMigrationOutcome {
    pub outcome: SyncOutcome,
    pub backup_path: Option<String>,
    pub backup_sha256: Option<String>,
    pub migrated_from_version: Option<u32>,
    pub schema_version: u32,
}

