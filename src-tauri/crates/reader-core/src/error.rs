use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Invalid URL '{url}': {source}")]
    InvalidUrl {
        url: String,
        #[source]
        source: url::ParseError,
    },

    #[error("Invalid regex pattern '{pattern}': {source}")]
    InvalidRegex {
        pattern: String,
        #[source]
        source: regex::Error,
    },

    #[error("Invalid CSS selector '{selector}': {detail}")]
    InvalidSelector { selector: String, detail: String },

    #[error("Invalid site profile: {0}")]
    InvalidProfile(String),

    #[error("URL host '{host}' is not supported by site profile '{profile_id}' (expected one of: {expected})")]
    HostMismatch {
        profile_id: String,
        host: String,
        expected: String,
    },

    #[error("No page rule in profile '{profile_id}' matched URL '{url}'")]
    NoMatchingPage { profile_id: String, url: String },

    #[error("Page '{page_id}' in profile '{profile_id}' is unsupported: {reason}")]
    UnsupportedPage {
        profile_id: String,
        page_id: String,
        reason: String,
    },

    #[error("Required field '{field}' was not matched on page '{page_id}' ({detail})")]
    MissingRequiredField {
        page_id: String,
        field: String,
        detail: String,
    },

    #[error("Entity not found: {0}")]
    NotFound(String),

    #[error("Work title must not be blank")]
    BlankWorkTitle,

    #[error("Series name must not be blank")]
    BlankSeriesName,

    #[error("Invalid enum value '{value}' for {kind}")]
    InvalidEnumValue { kind: &'static str, value: String },

    #[error("Unsupported local book format for '{path}': {detail}")]
    UnsupportedFormat { path: String, detail: String },

    #[error("Local document parse error ({format}): {detail}")]
    LocalParse { format: &'static str, detail: String },

    #[error("WebDAV network request failed")]
    Network,
    #[error("WebDAV credentials are required or were rejected")]
    AuthRequired,
    #[error("Remote resource changed")]
    PreconditionFailed,
    #[error("A strong ETag is required")]
    WeakValidator,
    #[error("Book digest does not match")]
    IntegrityMismatch,
    #[error("Transfer ended before the complete resource was received")]
    IncompleteTransfer,
    #[error("Conflict revision no longer matches")]
    ConflictRevisionMismatch,
    #[error("Progress sync is offline")]
    Offline,
    #[error("Another progress sync is using this database")]
    SyncInProgress,
    #[error("Invalid WebDAV configuration or resource path")]
    InvalidDavPath,
    #[error("WebDAV credentials require HTTPS outside loopback")]
    InsecureTransport,
    #[error("Invalid DAV multistatus response")]
    InvalidDavResponse,
    #[error("Unexpected WebDAV HTTP status {0}")]
    DavStatus(u16),
    #[error("Invalid progress snapshot")]
    InvalidSnapshot,
    #[error("Update check failed: {0}")]
    UpdateCheck(String),
}

impl CoreError {
    pub fn error_code(&self) -> &'static str {
        match self {
            Self::Io(_) => "io",
            Self::Sqlite(_) => "sqlite",
            Self::Json(_) => "json",
            Self::InvalidUrl { .. } => "invalidUrl",
            Self::InvalidRegex { .. } => "invalidRegex",
            Self::InvalidSelector { .. } => "invalidSelector",
            Self::InvalidProfile(_) => "invalidProfile",
            Self::HostMismatch { .. } => "hostMismatch",
            Self::NoMatchingPage { .. } => "noMatchingPage",
            Self::UnsupportedPage { .. } => "unsupportedPage",
            Self::MissingRequiredField { .. } => "missingRequiredField",
            Self::NotFound(_) => "notFound",
            Self::BlankWorkTitle => "blankWorkTitle",
            Self::BlankSeriesName => "blankSeriesName",
            Self::InvalidEnumValue { .. } => "invalidEnumValue",
            Self::UnsupportedFormat { .. } => "unsupportedFormat",
            Self::LocalParse { .. } => "localParse",
            Self::Network => "network",
            Self::AuthRequired => "authRequired",
            Self::PreconditionFailed => "preconditionFailed",
            Self::WeakValidator => "weakValidator",
            Self::IntegrityMismatch => "integrityMismatch",
            Self::IncompleteTransfer => "incompleteTransfer",
            Self::ConflictRevisionMismatch => "conflictRevisionMismatch",
            Self::Offline => "offline",
            Self::SyncInProgress => "syncInProgress",
            Self::InvalidDavPath => "invalidDavPath",
            Self::InsecureTransport => "insecureTransport",
            Self::InvalidDavResponse => "invalidDavResponse",
            Self::DavStatus(_) => "davStatus",
            Self::InvalidSnapshot => "invalidSnapshot",
            Self::UpdateCheck(_) => "updateCheck",
        }
    }
}
