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

pub use error::CoreError;
pub use store::{resolve_data_dir, ReaderStore};
pub use types::{
    ExportedSiteProfile, ProfileValidationResult, ProviderObservationStatus, ProviderSpreadAcceptance,
    SiteProfileVersionSummary, BootstrapState, CandidateMatch, CandidateMatchKind, CheckStatus, EditionSummary,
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
