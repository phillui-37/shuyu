use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DavAccountPurpose {
    #[default]
    Books,
    Sync,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DavPreset {
    Nextcloud,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DavAccountPublic {
    pub account_id: String,
    pub name: String,
    #[serde(default)]
    pub purpose: DavAccountPurpose,
    pub preset: DavPreset,
    pub base_url: String,
    pub book_root_href: String,
    pub sync_href: String,
    pub username: String,
    pub has_credential: bool,
    pub updated_at: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DavAccountInput {
    pub account_id: String,
    pub name: String,
    #[serde(default)]
    pub purpose: DavAccountPurpose,
    pub preset: DavPreset,
    pub base_url: String,
    #[serde(default)]
    pub book_root_href: String,
    #[serde(default)]
    pub sync_href: String,
    pub username: String,
    #[serde(default, alias = "password")]
    pub secret: String,
    #[serde(default)]
    pub clear_secret: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DavConnectionStatus {
    pub status: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DavEntry {
    pub href: String,
    pub display_name: String,
    pub is_collection: bool,
    pub content_length: Option<u64>,
    pub etag: Option<String>,
    pub content_type: Option<String>,
    pub last_modified: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DavDownloadMeta {
    pub framed_complete: bool,
    pub received_bytes: u64,
    pub content_length: Option<u64>,
    pub etag: Option<String>,
    #[serde(default)]
    pub has_etag_header: bool,
    pub status: u16,
}


use crate::error::CoreError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ReaderFontFamily {
    #[serde(rename = "serif")]
    #[default]
    Serif,
    #[serde(rename = "sans")]
    Sans,
}

impl ReaderFontFamily {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Serif => "serif",
            Self::Sans => "sans",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PageTurnDirection {
    #[default]
    Auto,
    Rtl,
    Ltr,
}

impl PageTurnDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Rtl => "rtl",
            Self::Ltr => "ltr",
        }
    }

    pub fn is_auto(self) -> bool {
        matches!(self, Self::Auto)
    }

    pub fn to_non_auto(self) -> Option<Self> {
        (!self.is_auto()).then_some(self)
    }
}

impl fmt::Display for PageTurnDirection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PageTurnDirection {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "auto" => Ok(Self::Auto),
            "rtl" => Ok(Self::Rtl),
            "ltr" => Ok(Self::Ltr),
            other => Err(CoreError::InvalidEnumValue {
                kind: "PageTurnDirection",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReaderHudMetric {
    Clock,
    ReadSpeed,
    ContinuousTime,
    ChapterRemainingPages,
    ChapterEta,
    BookEta,
    Battery,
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
#[serde(rename_all = "camelCase")]
pub struct ReaderSettings {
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
}

impl Default for ReaderSettings {
    fn default() -> Self {
        Self {
            font_size: 19,
            font_family: ReaderFontFamily::Serif,
            hud_enabled: default_true(),
            hud_metrics: default_hud_metrics(),
            reminders_enabled: default_true(),
            rest_reminder_minutes: default_rest_reminder_minutes(),
        }
    }
}

impl ReaderSettings {
    pub fn clamp(&mut self) {
        self.font_size = self.font_size.clamp(14, 28);
        let mut deduped = Vec::with_capacity(2);
        for metric in self.hud_metrics.iter().copied() {
            if !deduped.contains(&metric) {
                deduped.push(metric);
                if deduped.len() == 2 {
                    break;
                }
            }
        }
        self.hud_metrics = deduped;
        self.rest_reminder_minutes = self.rest_reminder_minutes.min(180);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
pub enum WorkStatus {
    #[default]
    #[serde(rename = "unread")]
    Unread,
    #[serde(rename = "reading")]
    Reading,
    #[serde(rename = "read")]
    Read,
}

impl WorkStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unread => "unread",
            Self::Reading => "reading",
            Self::Read => "read",
        }
    }
}

impl fmt::Display for WorkStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for WorkStatus {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "unread" => Ok(Self::Unread),
            "reading" => Ok(Self::Reading),
            "read" => Ok(Self::Read),
            other => Err(CoreError::InvalidEnumValue {
                kind: "WorkStatus",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ReadingDirection {
    #[serde(rename = "auto")]
    Auto,
    #[default]
    #[serde(rename = "vertical-rl")]
    VerticalRl,
    #[serde(rename = "horizontal-tb")]
    HorizontalTb,
}

impl ReadingDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::VerticalRl => "vertical-rl",
            Self::HorizontalTb => "horizontal-tb",
        }
    }
}

impl fmt::Display for ReadingDirection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ReadingDirection {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "auto" => Ok(Self::Auto),
            "vertical-rl" => Ok(Self::VerticalRl),
            "horizontal-tb" => Ok(Self::HorizontalTb),
            other => Err(CoreError::InvalidEnumValue {
                kind: "ReadingDirection",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum SpreadMode {
    #[serde(rename = "paired")]
    Paired,
    #[serde(rename = "single")]
    Single,
    #[default]
    #[serde(rename = "unknown")]
    Unknown,
}

impl SpreadMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Paired => "paired",
            Self::Single => "single",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for SpreadMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SpreadMode {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "paired" => Ok(Self::Paired),
            "single" => Ok(Self::Single),
            "unknown" => Ok(Self::Unknown),
            other => Err(CoreError::InvalidEnumValue {
                kind: "SpreadMode",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum CheckStatus {
    #[default]
    #[serde(rename = "untested")]
    Untested,
    #[serde(rename = "pass")]
    Pass,
    #[serde(rename = "partial")]
    Partial,
    #[serde(rename = "fail")]
    Fail,
}

impl CheckStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Untested => "untested",
            Self::Pass => "pass",
            Self::Partial => "partial",
            Self::Fail => "fail",
        }
    }
}

impl fmt::Display for CheckStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CheckStatus {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "untested" => Ok(Self::Untested),
            "pass" => Ok(Self::Pass),
            "partial" => Ok(Self::Partial),
            "fail" => Ok(Self::Fail),
            other => Err(CoreError::InvalidEnumValue {
                kind: "CheckStatus",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Stage1Capability {
    #[serde(rename = "login")]
    Login,
    #[serde(rename = "session_persist")]
    SessionPersist,
    #[serde(rename = "open_book")]
    OpenBook,
    #[serde(rename = "extract_metadata")]
    ExtractMetadata,
    #[serde(rename = "read_position")]
    ReadPosition,
    #[serde(rename = "restore_position")]
    RestorePosition,
}

impl Stage1Capability {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::SessionPersist => "session_persist",
            Self::OpenBook => "open_book",
            Self::ExtractMetadata => "extract_metadata",
            Self::ReadPosition => "read_position",
            Self::RestorePosition => "restore_position",
        }
    }
}

impl fmt::Display for Stage1Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Stage1Capability {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "login" => Ok(Self::Login),
            "session_persist" => Ok(Self::SessionPersist),
            "open_book" => Ok(Self::OpenBook),
            "extract_metadata" => Ok(Self::ExtractMetadata),
            "read_position" => Ok(Self::ReadPosition),
            "restore_position" => Ok(Self::RestorePosition),
            other => Err(CoreError::InvalidEnumValue {
                kind: "Stage1Capability",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum PositionPrecision {
    #[serde(rename = "first-line")]
    FirstLine,
    #[serde(rename = "epub-cfi")]
    EpubCfi,
    #[serde(rename = "pdf-page")]
    PdfPage,
    #[serde(rename = "txt-offset")]
    TxtOffset,
    #[serde(rename = "kindle-location")]
    KindleLocation,
    #[default]
    #[serde(rename = "chapter-only")]
    ChapterOnly,
    #[serde(rename = "manual-location")]
    ManualLocation,
}

impl PositionPrecision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FirstLine => "first-line",
            Self::EpubCfi => "epub-cfi",
            Self::PdfPage => "pdf-page",
            Self::TxtOffset => "txt-offset",
            Self::KindleLocation => "kindle-location",
            Self::ChapterOnly => "chapter-only",
            Self::ManualLocation => "manual-location",
        }
    }
}

impl fmt::Display for PositionPrecision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PositionPrecision {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "first-line" => Ok(Self::FirstLine),
            "epub-cfi" => Ok(Self::EpubCfi),
            "pdf-page" => Ok(Self::PdfPage),
            "txt-offset" => Ok(Self::TxtOffset),
            "kindle-location" => Ok(Self::KindleLocation),
            "chapter-only" => Ok(Self::ChapterOnly),
            "manual-location" => Ok(Self::ManualLocation),
            other => Err(CoreError::InvalidEnumValue {
                kind: "PositionPrecision",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum SourceRelation {
    #[default]
    #[serde(rename = "separate")]
    Separate,
    #[serde(rename = "same-edition")]
    SameEdition,
    #[serde(rename = "translation")]
    Translation,
}

impl SourceRelation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Separate => "separate",
            Self::SameEdition => "same-edition",
            Self::Translation => "translation",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RestoreMethod {
    #[serde(rename = "first-line-dom")]
    FirstLineDom,
    #[serde(rename = "chapter-only")]
    ChapterOnly,
    #[serde(rename = "kindle-goto")]
    KindleGoto,
    #[serde(rename = "url-only")]
    UrlOnly,
    #[serde(rename = "manual-prompt")]
    ManualPrompt,
}

impl RestoreMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ChapterOnly => "chapter-only",
            Self::FirstLineDom => "first-line-dom",
            Self::KindleGoto => "kindle-goto",
            Self::UrlOnly => "url-only",
            Self::ManualPrompt => "manual-prompt",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourcePosition {
    #[serde(default)]
    pub chapter_id: Option<String>,
    #[serde(default)]
    pub chapter_title: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub paragraph_index: Option<u32>,
    #[serde(default)]
    pub char_offset: Option<u32>,
    #[serde(default)]
    pub first_line_snippet: Option<String>,
    #[serde(default)]
    pub kindle_location: Option<String>,
    #[serde(default)]
    pub epub_cfi: Option<String>,
    #[serde(default)]
    pub page_number: Option<u32>,
    #[serde(default)]
    pub page_ratio: Option<f64>,
    #[serde(default)]
    pub content_hash: Option<String>,
    pub precision: PositionPrecision,
    pub direction: ReadingDirection,
    pub spread_mode: SpreadMode,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DavSourceAlias {
    pub account_id: String,
    pub href: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceRecord {
    pub source_id: String,
    pub edition_id: String,
    pub work_id: String,
    pub provider_id: String,
    pub identity_key: String,
    pub title: String,
    pub author: String,
    pub url: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub file_hash: Option<String>,
    #[serde(default)]
    pub file_size: Option<u64>,
    #[serde(default)]
    pub edition_label: Option<String>,
    #[serde(default)]
    pub detected_direction: Option<ReadingDirection>,
    pub direction_pref: ReadingDirection,
    #[serde(default)]
    pub page_turn_direction: PageTurnDirection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dav_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dav_href: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dav_etag: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dav_aliases: Vec<DavSourceAlias>,
    #[serde(default)]
    pub content_missing: bool,
    #[serde(default)]
    pub metadata_placeholder: bool,
    #[serde(default)]
    pub position: Option<SourcePosition>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditionSummary {
    pub edition_id: String,
    pub work_id: String,
    pub label: String,
    pub sources: Vec<SourceRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShelfTagScope {
    SeriesId(String),
    Volume,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSummary {
    pub work_id: String,
    pub title: String,
    pub author: String,
    pub status: WorkStatus,
    pub editions: Vec<EditionSummary>,
    #[serde(default)]
    pub last_read_source_id: Option<String>,
    #[serde(default)]
    pub last_read_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_id: Option<String>,
    #[serde(default)]
    pub series_name: Option<String>,
    #[serde(default)]
    pub volume_number: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub volume_tags: Vec<String>,
    #[serde(default)]
    pub cover_data_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiteProfileSummary {
    pub id: String,
    pub name: String,
    pub hosts: Vec<String>,
    pub raw_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stage1CheckRecord {
    pub platform: String,
    pub provider_id: String,
    pub capability: Stage1Capability,
    pub status: CheckStatus,
    pub notes: String,
    pub observed_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebugFeedbackRecord {
    pub id: String,
    pub text: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapState {
    #[serde(default)]
    pub app_version: String,
    pub platform: String,
    pub arch: String,
    pub portable: bool,
    pub data_dir: String,
    pub settings: ReaderSettings,
    pub works: Vec<WorkSummary>,
    pub profiles: Vec<SiteProfileSummary>,
    #[serde(rename = "stage1Checks")]
    pub stage1_checks: Vec<Stage1CheckRecord>,
    #[serde(default)]
    pub spread_acceptances: Vec<ProviderSpreadAcceptance>,
    #[serde(default)]
    pub debug_feedback: Vec<DebugFeedbackRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeResult {
    #[serde(default)]
    pub status: ProviderObservationStatus,
    #[serde(default)]
    pub missing_fields: Vec<String>,
    #[serde(default)]
    pub diagnostic_message: Option<String>,
    #[serde(default)]
    pub can_persist_position: bool,
    #[serde(default)]
    pub location_total: Option<u64>,
    #[serde(default)]
    pub progress_percent: Option<u8>,
    pub url: String,
    pub page_title: String,
    #[serde(default)]
    pub matched_page_id: Option<String>,
    #[serde(default)]
    pub restricted_message: Option<String>,
    #[serde(default)]
    pub identity_key: Option<String>,
    #[serde(default)]
    pub work_id_from_site: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    pub position: SourcePosition,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertSourceInput {
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub target_work_id: Option<String>,
    #[serde(default)]
    pub relation: Option<SourceRelation>,
    pub provider_id: String,
    pub identity_key: String,
    pub title: String,
    pub author: String,
    pub url: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub file_hash: Option<String>,
    #[serde(default)]
    pub file_size: Option<u64>,
    #[serde(default)]
    pub edition_label: Option<String>,
    #[serde(default)]
    pub detected_direction: Option<ReadingDirection>,
    #[serde(default)]
    pub direction_pref: Option<ReadingDirection>,
    #[serde(default)]
    pub page_turn_direction: Option<PageTurnDirection>,
    #[serde(default)]
    pub position: Option<SourcePosition>,
    #[serde(default)]
    pub series_name: Option<String>,
    #[serde(default)]
    pub volume_number: Option<String>,
    #[serde(default)]
    pub cover_data_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreOutcome {
    pub restored: bool,
    pub method: RestoreMethod,
    pub target_url: String,
    pub detail: String,
    #[serde(default)]
    pub verified_snippet: bool,
    #[serde(default)]
    pub kindle_location: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LocalFormat {
    #[serde(rename = "epub")]
    Epub,
    #[serde(rename = "pdf")]
    Pdf,
    #[serde(rename = "txt")]
    Txt,
}

impl LocalFormat {
    pub fn provider_id(self) -> &'static str {
        match self {
            Self::Epub => "local-epub",
            Self::Pdf => "local-pdf",
            Self::Txt => "local-txt",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IdentifierQuality {
    #[serde(rename = "isbn")]
    Isbn,
    #[serde(rename = "publisher-id")]
    PublisherId,
    #[serde(rename = "pdf-id")]
    PdfId,
    #[serde(rename = "manual")]
    Manual,
    #[serde(rename = "none")]
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalFileInspection {
    pub format: LocalFormat,
    pub provider_id: String,
    pub file_path: String,
    pub file_name: String,
    pub file_hash: String,
    pub file_size: u64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub edition_label: Option<String>,
    #[serde(default)]
    pub identity_key: Option<String>,
    pub identifier_quality: IdentifierQuality,
    #[serde(default)]
    pub raw_identifiers: Vec<String>,
    #[serde(default)]
    pub detected_direction: Option<ReadingDirection>,
    pub metadata_incomplete: bool,
    #[serde(default)]
    pub encoding: Option<String>,
    #[serde(default)]
    pub page_count: Option<u32>,
    #[serde(default)]
    pub chapter_count: Option<u32>,
    #[serde(default)]
    pub total_chars: Option<u64>,
    #[serde(default)]
    pub series_name: Option<String>,
    #[serde(default)]
    pub volume_number: Option<String>,
    #[serde(default)]
    pub cover_data_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CandidateMatchKind {
    #[serde(rename = "exact-source-hash")]
    ExactSourceHash,
    #[serde(rename = "exact-identity-key")]
    ExactIdentityKey,
    #[serde(rename = "same-title-author")]
    SameTitleAuthor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateMatch {
    pub kind: CandidateMatchKind,
    pub work_id: String,
    pub work_title: String,
    pub work_author: String,
    #[serde(default)]
    pub edition_id: Option<String>,
    #[serde(default)]
    pub edition_label: Option<String>,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub source_provider_id: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    pub content_changed: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalInspectionResponse {
    pub inspection: LocalFileInspection,
    pub candidates: Vec<CandidateMatch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpubSpineItem {
    pub index: usize,
    pub idref: String,
    pub href: String,
    pub title: String,
    pub char_count: usize,
    pub is_image_only: bool,
    #[serde(default)]
    pub spread_property: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpubTocItem {
    pub title: String,
    pub href: String,
    #[serde(default)]
    pub spine_index: Option<usize>,
    pub level: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpubManifestPayload {
    pub title: String,
    pub author: String,
    #[serde(default)]
    pub detected_direction: Option<ReadingDirection>,
    pub spine: Vec<EpubSpineItem>,
    pub toc: Vec<EpubTocItem>,
    pub total_chars: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpubChapterPayload {
    pub spine_index: usize,
    pub href: String,
    pub title: String,
    pub html: String,
    #[serde(default)]
    pub detected_direction: Option<ReadingDirection>,
    pub plain_text_len: usize,
    pub is_image_only: bool,
    #[serde(default)]
    pub spread_property: Option<String>,
    pub char_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TxtParagraph {
    pub index: u32,
    pub char_start: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TxtSectionPayload {
    pub index: usize,
    pub title: String,
    pub char_start: u64,
    pub char_end: u64,
    pub paragraphs: Vec<TxtParagraph>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TxtDocumentPayload {
    pub encoding: String,
    pub total_chars: u64,
    pub sections: Vec<TxtSectionPayload>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalBookOpenResult {
    pub source: SourceRecord,
    pub work: WorkSummary,
    pub format: LocalFormat,
    pub file_missing: bool,
    #[serde(default)]
    pub confirmation_required: bool,
    #[serde(default)]
    pub mismatch_reason: Option<String>,
    #[serde(default)]
    pub candidate_hash: Option<String>,
    #[serde(default)]
    pub source_revision: Option<String>,
    pub content_changed: bool,
    #[serde(default)]
    pub previous_hash: Option<String>,
    #[serde(default)]
    pub current_hash: Option<String>,
    #[serde(default)]
    pub epub: Option<EpubManifestPayload>,
    #[serde(default)]
    pub txt: Option<TxtDocumentPayload>,
    #[serde(default)]
    pub pdf_page_count: Option<u32>,
    #[serde(default)]
    pub detected_direction: Option<ReadingDirection>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProviderObservationStatus {
    Ready,
    UnmatchedUrl,
    MissingFields,
    AuthRequired,
    #[default]
    PositionUnavailable,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileValidationResult {
    pub valid: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub profile_id: Option<String>,
    pub name: Option<String>,
    pub hosts: Vec<String>,
    pub page_ids: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiteProfileVersionSummary {
    pub version: i64,
    pub saved_at: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportedSiteProfile {
    pub profile_id: String,
    pub name: String,
    pub version: i64,
    pub raw_json: String,
    pub history: Vec<SiteProfileVersionSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSpreadAcceptance {
    pub provider_id: String,
    pub platform: String,
    pub mode: SpreadMode,
    pub accepted: bool,
    pub updated_at: String,
}
