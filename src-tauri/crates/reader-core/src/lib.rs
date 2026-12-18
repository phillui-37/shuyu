pub mod cache;
pub mod error;
pub(crate) mod file_lock;
pub mod local;
pub mod rules;
pub mod scripts;
pub mod store;
pub mod sync;
pub mod types;
pub mod update;
pub mod webdav;

pub use cache::{BookCache, BookCachePruneReport, BookCacheStatus, CacheResult, CachedBookEntry};
pub use error::CoreError;
pub use store::{
    cover_extension_for_mime, cover_mime_for_extension, is_valid_sha256_hex, parse_cover_filename,
    resolve_data_dir, ReaderStore, MAX_COVER_BYTES,
};
pub use types::{
    ExportedSiteProfile, ProfileValidationResult, ProviderObservationStatus, ProviderSpreadAcceptance,
    SiteProfileVersionSummary, BootstrapState, CandidateMatch, CandidateMatchKind, CheckStatus, DebugFeedbackRecord, EditionSummary,
    EpubChapterPayload, EpubManifestPayload, EpubSpineItem, EpubTocItem, IdentifierQuality,
    LocalBookOpenResult, LocalFileInspection, LocalFormat, LocalInspectionResponse,
    PositionPrecision, ProbeResult, PageTurnDirection, ReaderFontFamily, ReaderHudMetric, ReaderSettings, ReadingDirection, RestoreMethod, RestoreOutcome,
    SiteProfileSummary, SourcePosition, SourceRecord, SourceRelation, SpreadMode,
    Stage1Capability, Stage1CheckRecord, TxtDocumentPayload, TxtParagraph, TxtSectionPayload,
    UpsertSourceInput, WorkStatus, WorkSummary,
};
pub use types::{
    DavAccountInput, DavAccountPublic, DavAccountPurpose, DavConnectionStatus, DavDownloadMeta,
    DavEntry, DavPreset,
};
pub use update::{
    check_for_update, validate_github_release_url, ReleaseAsset, ReleaseAssetMatch,
    UpdateCheckResult, UpdateCheckStatus,
};
