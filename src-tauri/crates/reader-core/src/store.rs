use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use chrono::{SecondsFormat, Utc};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use sha2::{Digest, Sha256};
use uuid::Uuid;

mod stage3;
pub use stage3::DavSourceBinding;

use crate::error::CoreError;
use crate::rules::parse_site_profile;
use crate::types::{
    ExportedSiteProfile, ProviderSpreadAcceptance, SiteProfileVersionSummary,
    BootstrapState, CandidateMatch, CandidateMatchKind, CheckStatus, DavSourceAlias, DebugFeedbackRecord, EditionSummary,
    PositionPrecision, PageTurnDirection, ReadingDirection, SiteProfileSummary, SourcePosition, SourceRecord,
    SourceRelation, SpreadMode, Stage1Capability, Stage1CheckRecord, UpsertSourceInput, WorkStatus,
    ReaderSettings, ShelfTagScope, WorkSummary,
};

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS series (
    series_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS series_tombstones (
    series_id TEXT PRIMARY KEY,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS works (
    work_id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    author TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'unread',
    last_read_source_id TEXT,
    last_read_at TEXT,
    series_id TEXT REFERENCES series(series_id) ON DELETE SET NULL,
    series_name TEXT,
    series_updated_at TEXT,
    volume_number TEXT,
    cover_path TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS tags (
    tag_id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS shelf_tag_links (
    link_key TEXT PRIMARY KEY,
    series_id TEXT REFERENCES series(series_id) ON DELETE CASCADE,
    work_id TEXT REFERENCES works(work_id) ON DELETE CASCADE,
    tag_id TEXT NOT NULL REFERENCES tags(tag_id) ON DELETE CASCADE,
    updated_at TEXT NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0,
    CHECK ((series_id IS NOT NULL AND work_id IS NULL) OR (series_id IS NULL AND work_id IS NOT NULL))
);

CREATE INDEX IF NOT EXISTS idx_shelf_tag_links_series ON shelf_tag_links(series_id);
CREATE INDEX IF NOT EXISTS idx_shelf_tag_links_work ON shelf_tag_links(work_id);

CREATE TABLE IF NOT EXISTS editions (
    edition_id TEXT PRIMARY KEY,
    work_id TEXT NOT NULL REFERENCES works(work_id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    language TEXT,
    sort_order INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_editions_work_id ON editions(work_id);

CREATE TABLE IF NOT EXISTS sources (
    source_id TEXT PRIMARY KEY,
    edition_id TEXT NOT NULL REFERENCES editions(edition_id) ON DELETE CASCADE,
    work_id TEXT NOT NULL REFERENCES works(work_id) ON DELETE CASCADE,
    provider_id TEXT NOT NULL,
    identity_key TEXT NOT NULL,
    title TEXT NOT NULL,
    author TEXT NOT NULL DEFAULT '',
    url TEXT NOT NULL,
    language TEXT,
    direction_pref TEXT NOT NULL DEFAULT 'vertical-rl',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sources_work_id ON sources(work_id);
CREATE INDEX IF NOT EXISTS idx_sources_edition_id ON sources(edition_id);
CREATE INDEX IF NOT EXISTS idx_sources_identity_key ON sources(identity_key);

CREATE TABLE IF NOT EXISTS source_positions (
    source_id TEXT PRIMARY KEY REFERENCES sources(source_id) ON DELETE CASCADE,
    chapter_id TEXT,
    chapter_title TEXT,
    url TEXT,
    paragraph_index INTEGER,
    char_offset INTEGER,
    first_line_snippet TEXT,
    kindle_location TEXT,
    precision TEXT NOT NULL,
    direction TEXT NOT NULL,
    spread_mode TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS site_profiles (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    hosts_json TEXT NOT NULL,
    raw_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS stage1_checks (
    platform TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    capability TEXT NOT NULL,
    status TEXT NOT NULL,
    notes TEXT NOT NULL DEFAULT '',
    observed_at TEXT NOT NULL,
    PRIMARY KEY (platform, provider_id, capability)
);

CREATE TABLE IF NOT EXISTS debug_feedback (
    id TEXT PRIMARY KEY,
    text TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT
);

CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
"#;

pub fn resolve_data_dir(exe_path: &Path, fallback_app_data: &Path) -> (PathBuf, bool) {
    if let Some(exe_dir) = exe_path.parent() {
        if exe_dir.join("portable.marker").exists() {
            return (exe_dir.join("data"), true);
        }
    }
    (fallback_app_data.to_path_buf(), false)
}

pub(crate) fn now_utc_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub const MAX_COVER_BYTES: usize = 2 * 1024 * 1024;

pub fn cover_extension_for_mime(mime: &str) -> Option<&'static str> {
    match mime {
        "image/jpeg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/webp" => Some("webp"),
        "image/gif" => Some("gif"),
        _ => None,
    }
}

pub fn cover_mime_for_extension(ext: &str) -> Option<&'static str> {
    match ext {
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

pub fn is_valid_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn parse_cover_filename(filename: &str) -> Option<(&str, &str, &'static str)> {
    if filename.contains(['/', '\\', '\0']) {
        return None;
    }
    let (sha256, ext) = filename.split_once('.')?;
    if ext.contains('.') || !is_valid_sha256_hex(sha256) {
        return None;
    }
    let mime = match ext {
        "jpg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return None,
    };
    Some((sha256, ext, mime))
}

pub(crate) struct StoredCover {
    pub(crate) path: PathBuf,
    pub(crate) sha256: String,
    pub(crate) mime: &'static str,
}

pub(crate) struct TempCover(pub(crate) Option<PathBuf>);

impl Drop for TempCover {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

pub struct ReaderStore {
    pub(crate) conn: Connection,
    data_dir: Option<PathBuf>,
    cover_url_prefix: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ShelfDeleteOutcome {
    pub deleted_source_ids: Vec<String>,
    pub removed_dav_bindings: Vec<(String, String)>,
    pub works: Vec<WorkSummary>,
}

impl ReaderStore {
    pub fn open(db_path: &Path, seed_profiles_dir: Option<&Path>) -> Result<Self, CoreError> {
        if db_path != Path::new(":memory:") {
            if let Some(parent) = db_path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)?;
                }
            }
        }

        let mut conn = Connection::open(db_path)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        conn.execute_batch(SCHEMA_SQL)?;
        let had_page_turn_col = has_column(&conn, "sources", "page_turn_direction")?;
        ensure_stage2_columns(&conn)?;
        ensure_column(&conn, "sources", "page_turn_direction", "TEXT NOT NULL DEFAULT 'auto'")?;
        if !had_page_turn_col {
            migrate_legacy_page_turn_direction(&conn)?;
        }
        ensure_column(&conn, "works", "series_id", "TEXT REFERENCES series(series_id) ON DELETE SET NULL")?;
        ensure_column(&conn, "works", "series_name", "TEXT")?;
        ensure_column(&conn, "works", "series_updated_at", "TEXT")?;
        ensure_column(&conn, "works", "volume_number", "TEXT")?;
        ensure_column(&conn, "works", "cover_path", "TEXT")?;
        ensure_column(&conn, "works", "cover_sha256", "TEXT")?;
        ensure_column(&conn, "works", "cover_mime", "TEXT")?;
        ensure_column(&conn, "works", "cover_updated_at", "TEXT")?;
        migrate_series_and_shelf_tags(&mut conn)?;
        stage3::migrate(&mut conn)?;
        let tx = conn.transaction()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS site_profile_versions (
                profile_id TEXT NOT NULL, version INTEGER NOT NULL, raw_json TEXT NOT NULL,
                saved_at TEXT NOT NULL, PRIMARY KEY (profile_id, version)
            );
            CREATE TABLE IF NOT EXISTS provider_spread_acceptances (
                provider_id TEXT NOT NULL, platform TEXT NOT NULL, mode TEXT NOT NULL,
                accepted INTEGER NOT NULL, updated_at TEXT NOT NULL,
                PRIMARY KEY (provider_id, platform, mode)
            );",
        )?;
        tx.commit()?;

        let data_dir = (db_path != Path::new(":memory:"))
            .then(|| db_path.parent().map(Path::to_path_buf))
            .flatten();
        let store = Self { conn, data_dir, cover_url_prefix: None };
        if let Some(dir) = seed_profiles_dir {
            store.seed_profiles_from_dir(dir)?;
        }
        Ok(store)
    }

    /// Open a worker connection to a database migrated during application startup.
    pub fn open_existing(db_path: &Path) -> Result<Self, CoreError> {
        let conn = Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "foreign_keys", true)?;
        Ok(Self { conn, data_dir: db_path.parent().map(Path::to_path_buf), cover_url_prefix: None })
    }

    pub fn set_cover_url_prefix(&mut self, prefix: impl Into<String>) {
        let trimmed = prefix.into();
        let trimmed = trimmed.trim_end_matches('/').to_owned();
        self.cover_url_prefix = (!trimmed.is_empty()).then_some(trimmed);
    }

    pub(crate) fn data_dir(&self) -> Option<&Path> {
        self.data_dir.as_deref()
    }

    pub fn sync_bundled_profile(&self, raw_json: &str) -> Result<(), CoreError> {
        let parsed = parse_site_profile(raw_json)?;
        let hosts_json = serde_json::to_string(&parsed.hosts)?;
        let now = now_utc_iso();
        let existing: Option<String> = self
            .conn
            .query_row(
                "SELECT raw_json FROM site_profiles WHERE id = ?1",
                [&parsed.id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(existing_raw) = existing else {
            self.conn.execute(
                "INSERT INTO site_profiles (id, name, hosts_json, raw_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![parsed.id, parsed.name, hosts_json, raw_json, now],
            )?;
            return Ok(());
        };
        let user_edited_versions: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM site_profile_versions WHERE profile_id = ?1",
            [&parsed.id],
            |row| row.get(0),
        )?;
        if user_edited_versions > 0 {
            return Ok(());
        }
        let bundled_version = serde_json::from_str::<serde_json::Value>(raw_json)
            .ok()
            .and_then(|v| v.get("version").and_then(|n| n.as_u64()))
            .unwrap_or(0);
        let stored_version = serde_json::from_str::<serde_json::Value>(&existing_raw)
            .ok()
            .and_then(|v| v.get("version").and_then(|n| n.as_u64()))
            .unwrap_or(0);
        if bundled_version > stored_version {
            self.conn.execute(
                "UPDATE site_profiles SET name = ?2, hosts_json = ?3, raw_json = ?4, updated_at = ?5
                 WHERE id = ?1",
                params![parsed.id, parsed.name, hosts_json, raw_json, now],
            )?;
        }
        Ok(())
    }

    fn seed_profiles_from_dir(&self, dir: &Path) -> Result<(), CoreError> {
        if !dir.exists() {
            return Ok(());
        }

        let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            })
            .collect();
        entries.sort();

        for path in entries {
            let raw_json = fs::read_to_string(&path)?;
            self.sync_bundled_profile(&raw_json)?;
        }
        Ok(())
    }

    pub fn get_bootstrap_state(
        &self,
        platform: &str,
        arch: &str,
        portable: bool,
        data_dir: &Path,
    ) -> Result<BootstrapState, CoreError> {
        Ok(BootstrapState {
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            platform: platform.to_string(),
            arch: arch.to_string(),
            portable,
            data_dir: data_dir.to_string_lossy().into_owned(),
            settings: self.get_reader_settings()?,
            works: self.list_works()?,
            profiles: self.list_profiles()?,
            stage1_checks: self.list_stage1_checks()?,
            spread_acceptances: self.list_provider_spread_acceptances()?,
            debug_feedback: self.list_debug_feedback()?,
        })
    }

    pub fn get_app_setting(&self, key: &str) -> Result<Option<String>, CoreError> {
        Ok(self
            .conn
            .query_row("SELECT value FROM app_settings WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()?)
    }

    pub fn set_app_setting(&self, key: &str, value: &str) -> Result<(), CoreError> {
        self.conn.execute(
            "INSERT INTO app_settings (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![key, value, now_utc_iso()],
        )?;
        Ok(())
    }

    pub fn get_reader_settings(&self) -> Result<ReaderSettings, CoreError> {
        Ok(self
            .get_reader_settings_with_updated_at()?
            .map(|(settings, _)| settings)
            .unwrap_or_default())
    }

    pub fn get_reader_settings_with_updated_at(
        &self,
    ) -> Result<Option<(ReaderSettings, String)>, CoreError> {
        let row: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT value, updated_at FROM app_settings WHERE key = 'reader'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match row {
            Some((raw, updated_at)) => {
                let mut settings = serde_json::from_str::<ReaderSettings>(&raw)?;
                settings.clamp();
                Ok(Some((settings, updated_at)))
            }
            None => Ok(None),
        }
    }

    pub fn save_reader_settings(&self, mut settings: ReaderSettings) -> Result<(), CoreError> {
        settings.clamp();
        let value = serde_json::to_string(&settings)?;
        let prev_updated_at: Option<String> = self
            .conn
            .query_row(
                "SELECT updated_at FROM app_settings WHERE key = 'reader'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let updated_at = next_monotonic_iso(prev_updated_at.as_deref());
        self.conn.execute(
            "INSERT INTO app_settings (key, value, updated_at) VALUES ('reader', ?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![value, updated_at],
        )?;
        Ok(())
    }

    pub fn save_reader_settings_with_timestamp(
        &self,
        mut settings: ReaderSettings,
        updated_at: &str,
    ) -> Result<(), CoreError> {
        settings.clamp();
        let value = serde_json::to_string(&settings)?;
        self.conn.execute(
            "INSERT INTO app_settings (key, value, updated_at) VALUES ('reader', ?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![value, updated_at],
        )?;
        Ok(())
    }

    pub fn save_work_cover(
        &self,
        work_id: &str,
        cover_data_url: &str,
    ) -> Result<Vec<WorkSummary>, CoreError> {
        let exists = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM works WHERE work_id = ?1)",
            [work_id],
            |row| row.get::<_, bool>(0),
        )?;
        if !exists {
            return Err(CoreError::NotFound(format!("work '{work_id}'")));
        }
        let (stored, mut temp_cover) = self.write_cover(work_id, cover_data_url)?;
        let tx = Transaction::new_unchecked(&self.conn, rusqlite::TransactionBehavior::Immediate)?;
        let old_cover_path: Option<String> = tx
            .query_row(
                "SELECT cover_path FROM works WHERE work_id = ?1",
                [work_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        let now = now_utc_iso();
        let changed = tx.execute(
            "UPDATE works
             SET cover_path = ?1, cover_sha256 = ?2, cover_mime = ?3, cover_updated_at = ?4, updated_at = ?4
             WHERE work_id = ?5",
            params![
                stored.path.to_string_lossy().into_owned(),
                stored.sha256,
                stored.mime,
                now,
                work_id
            ],
        )?;
        if changed == 0 {
            return Err(CoreError::NotFound(format!("work '{work_id}'")));
        }
        tx.commit()?;
        temp_cover.0.take();
        self.cleanup_unused_cover(old_cover_path.as_deref());
        self.list_works()
    }

    pub fn work_has_usable_cover(&self, work_id: &str) -> Result<bool, CoreError> {
        let cover_path: Option<String> = self
            .conn
            .query_row(
                "SELECT cover_path FROM works WHERE work_id = ?1",
                [work_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        Ok(cover_path
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .is_some_and(|value| Path::new(value).is_file()))
    }

    pub fn backfill_work_cover_bytes(
        &self,
        work_id: &str,
        bytes: &[u8],
        mime: &str,
    ) -> Result<bool, CoreError> {
        if self.work_has_usable_cover(work_id)? {
            return Ok(false);
        }
        let (stored, mut temp_cover) = self.write_cover_bytes(bytes, mime)?;
        let tx = Transaction::new_unchecked(&self.conn, rusqlite::TransactionBehavior::Immediate)?;
        let existing_cover: Option<Option<String>> = tx
            .query_row(
                "SELECT cover_path FROM works WHERE work_id = ?1",
                [work_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(old_cover_path) = existing_cover else {
            return Ok(false);
        };
        if old_cover_path
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .is_some_and(|value| Path::new(value).is_file())
        {
            return Ok(false);
        }
        let now = now_utc_iso();
        let changed = tx.execute(
            "UPDATE works
             SET cover_path = ?1, cover_sha256 = ?2, cover_mime = ?3, cover_updated_at = ?4
             WHERE work_id = ?5",
            params![
                stored.path.to_string_lossy().into_owned(),
                stored.sha256,
                stored.mime,
                now,
                work_id,
            ],
        )?;
        tx.commit()?;
        if changed == 0 {
            return Ok(false);
        }
        temp_cover.0.take();
        self.cleanup_unused_cover(old_cover_path.as_deref());
        Ok(true)
    }

    pub(crate) fn backfill_work_cover_data_url(
        &self,
        work_id: &str,
        data_url: &str,
    ) -> Result<bool, CoreError> {
        if self.work_has_usable_cover(work_id)? {
            return Ok(false);
        }
        let (mime_type, encoded) = data_url
            .strip_prefix("data:")
            .and_then(|value| value.split_once(";base64,"))
            .ok_or_else(|| CoreError::LocalParse {
                format: "cover",
                detail: "Invalid cover data URL".into(),
            })?;
        let bytes = BASE64_STANDARD.decode(encoded).map_err(|error| CoreError::LocalParse {
            format: "cover",
            detail: error.to_string(),
        })?;
        self.backfill_work_cover_bytes(work_id, &bytes, mime_type)
    }

    pub(crate) fn apply_synced_cover(
        &self,
        work_id: &str,
        bytes: &[u8],
        mime: &str,
        cover_updated_at: &str,
    ) -> Result<bool, CoreError> {
        let exists = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM works WHERE work_id = ?1)",
            [work_id],
            |row| row.get::<_, bool>(0),
        )?;
        if !exists {
            return Ok(false);
        }
        let (stored, mut temp_cover) = self.write_cover_bytes(bytes, mime)?;
        let tx = Transaction::new_unchecked(&self.conn, rusqlite::TransactionBehavior::Immediate)?;
        let old_cover_path: Option<String> = tx
            .query_row(
                "SELECT cover_path FROM works WHERE work_id = ?1",
                [work_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        let changed = tx.execute(
            "UPDATE works
             SET cover_path = ?1, cover_sha256 = ?2, cover_mime = ?3, cover_updated_at = ?4
             WHERE work_id = ?5",
            params![
                stored.path.to_string_lossy().into_owned(),
                stored.sha256,
                stored.mime,
                cover_updated_at,
                work_id,
            ],
        )?;
        tx.commit()?;
        if changed == 0 {
            return Ok(false);
        }
        temp_cover.0.take();
        self.cleanup_unused_cover(old_cover_path.as_deref());
        Ok(true)
    }

    pub(crate) fn cleanup_unused_cover(&self, old_path: Option<&str>) {
        let Some(old) = old_path.filter(|value| !value.trim().is_empty()) else {
            return;
        };
        let Some(covers_dir) = self.data_dir.as_ref().map(|dir| dir.join("covers")) else {
            return;
        };
        let path = Path::new(old);
        if path.parent() != Some(covers_dir.as_path()) {
            return;
        }
        let referenced = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM works WHERE cover_path = ?1)",
                [old],
                |row| row.get::<_, bool>(0),
            )
            .unwrap_or(true);
        if !referenced {
            let _ = fs::remove_file(path);
        }
    }

    pub(crate) fn cleanup_unused_imported_file(&self, old_path: &str) {
        if old_path.trim().is_empty() {
            return;
        }
        let Some(import_dir) = self.data_dir.as_ref().map(|dir| dir.join("imported-books")) else {
            return;
        };
        let path = Path::new(old_path);
        if path.parent() != Some(import_dir.as_path()) {
            return;
        }
        let referenced = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sources WHERE url = ?1)",
                [old_path],
                |row| row.get::<_, bool>(0),
            )
            .unwrap_or(true);
        if !referenced {
            let _ = fs::remove_file(path);
        }
    }

    pub(crate) fn write_cover_bytes(
        &self,
        bytes: &[u8],
        mime_type: &str,
    ) -> Result<(StoredCover, TempCover), CoreError> {
        let extension = cover_extension_for_mime(mime_type).ok_or_else(|| {
            CoreError::UnsupportedFormat {
                path: "cover".into(),
                detail: format!("Unsupported cover type '{mime_type}'"),
            }
        })?;
        let canonical_mime = cover_mime_for_extension(extension).expect("extension maps to mime");
        if bytes.is_empty() || bytes.len() > MAX_COVER_BYTES {
            return Err(CoreError::LocalParse {
                format: "cover",
                detail: format!("Cover size {} outside allowed range", bytes.len()),
            });
        }
        let directory = self
            .data_dir
            .as_ref()
            .ok_or_else(|| CoreError::LocalParse {
                format: "cover",
                detail: "Cover storage unavailable for in-memory database".into(),
            })?
            .join("covers");
        fs::create_dir_all(&directory)?;
        let sha256 = crate::local::sha256_bytes(bytes);
        let path = directory.join(format!("{sha256}.{extension}"));
        if path.is_file()
            && crate::local::sha256_file(&path)
                .is_ok_and(|(existing_hash, existing_len)| existing_hash == sha256 && existing_len == bytes.len() as u64)
        {
            return Ok((
                StoredCover {
                    path,
                    sha256,
                    mime: canonical_mime,
                },
                TempCover(None),
            ));
        }
        let part = directory.join(format!(".{sha256}-{}.part", Uuid::new_v4()));
        if let Err(err) = fs::write(&part, bytes) {
            let _ = fs::remove_file(&part);
            return Err(err.into());
        }
        match fs::rename(&part, &path) {
            Ok(()) => Ok((
                StoredCover {
                    path: path.clone(),
                    sha256,
                    mime: canonical_mime,
                },
                TempCover(Some(path)),
            )),
            Err(err) => {
                let _ = fs::remove_file(&part);
                if path.is_file()
                    && crate::local::sha256_file(&path)
                        .is_ok_and(|(existing_hash, existing_len)| existing_hash == sha256 && existing_len == bytes.len() as u64)
                {
                    Ok((
                        StoredCover {
                            path,
                            sha256,
                            mime: canonical_mime,
                        },
                        TempCover(None),
                    ))
                } else {
                    Err(err.into())
                }
            }
        }
    }

    pub(crate) fn write_cover(
        &self,
        _work_id: &str,
        data_url: &str,
    ) -> Result<(StoredCover, TempCover), CoreError> {
        let (mime_type, encoded) = data_url
            .strip_prefix("data:")
            .and_then(|value| value.split_once(";base64,"))
            .ok_or_else(|| CoreError::LocalParse {
                format: "cover",
                detail: "Invalid cover data URL".into(),
            })?;
        let bytes = BASE64_STANDARD.decode(encoded).map_err(|error| CoreError::LocalParse {
            format: "cover",
            detail: error.to_string(),
        })?;
        self.write_cover_bytes(&bytes, mime_type)
    }

    pub fn list_profiles(&self) -> Result<Vec<SiteProfileSummary>, CoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, hosts_json, raw_json FROM site_profiles ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let id: String = row.get(0)?;
            let name: String = row.get(1)?;
            let hosts_json: String = row.get(2)?;
            let raw_json: String = row.get(3)?;
            Ok((id, name, hosts_json, raw_json))
        })?;

        let mut profiles = Vec::new();
        for row in rows {
            let (id, name, hosts_json, raw_json) = row?;
            let hosts: Vec<String> = serde_json::from_str(&hosts_json)?;
            profiles.push(SiteProfileSummary {
                id,
                name,
                hosts,
                raw_json,
            });
        }
        Ok(profiles)
    }

    pub fn get_profile(&self, profile_id: &str) -> Result<Option<SiteProfileSummary>, CoreError> {
        let row = self
            .conn
            .query_row(
                "SELECT id, name, hosts_json, raw_json FROM site_profiles WHERE id = ?1",
                params![profile_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?;

        match row {
            Some((id, name, hosts_json, raw_json)) => {
                let hosts: Vec<String> = serde_json::from_str(&hosts_json)?;
                Ok(Some(SiteProfileSummary {
                    id,
                    name,
                    hosts,
                    raw_json,
                }))
            }
            None => Ok(None),
        }
    }

    pub fn save_site_profile(&self, profile_json: &str) -> Result<SiteProfileSummary, CoreError> {
        let parsed = parse_site_profile(profile_json)?;
        let hosts_json = serde_json::to_string(&parsed.hosts)?;
        let now = now_utc_iso();

        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO site_profile_versions (profile_id, version, raw_json, saved_at)
             SELECT id, (SELECT COALESCE(MAX(version), 0) + 1 FROM site_profile_versions
                         WHERE profile_id = ?1), raw_json, updated_at
             FROM site_profiles WHERE id = ?1 AND raw_json <> ?2",
            params![parsed.id, profile_json],
        )?;
        tx.execute(
            "INSERT INTO site_profiles (id, name, hosts_json, raw_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
                 name = excluded.name,
                 hosts_json = excluded.hosts_json,
                 raw_json = excluded.raw_json,
                 updated_at = excluded.updated_at
             WHERE site_profiles.raw_json <> excluded.raw_json",
            params![parsed.id, parsed.name, hosts_json, profile_json, now],
        )?;

        tx.commit()?;
        Ok(SiteProfileSummary {
            id: parsed.id,
            name: parsed.name,
            hosts: parsed.hosts,
            raw_json: profile_json.to_string(),
        })
    }

    pub fn export_site_profile(&self, profile_id: &str) -> Result<ExportedSiteProfile, CoreError> {
        let tx = self.conn.unchecked_transaction()?;
        let (name, raw_json) = tx.query_row(
            "SELECT name, raw_json FROM site_profiles WHERE id = ?1",
            [profile_id], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?.ok_or_else(|| CoreError::InvalidProfile(format!("Unknown profile '{profile_id}'")))?;
        let history = {
            let mut stmt = tx.prepare(
                "SELECT version, saved_at FROM site_profile_versions WHERE profile_id = ?1 ORDER BY version",
            )?;
            let rows = stmt.query_map([profile_id], |row| Ok(SiteProfileVersionSummary {
                version: row.get(0)?, saved_at: row.get(1)?,
            }))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        tx.commit()?;
        Ok(ExportedSiteProfile {
            profile_id: profile_id.to_string(), name, raw_json,
            version: history.last().map_or(1, |entry| entry.version + 1), history,
        })
    }

    pub fn set_provider_spread_acceptance(
        &self, provider_id: &str, platform: &str, mode: SpreadMode, accepted: bool,
    ) -> Result<Vec<ProviderSpreadAcceptance>, CoreError> {
        self.conn.execute(
            "INSERT INTO provider_spread_acceptances VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(provider_id, platform, mode) DO UPDATE SET
             accepted = excluded.accepted, updated_at = excluded.updated_at",
            params![provider_id, platform, mode.as_str(), accepted, now_utc_iso()],
        )?;
        self.list_provider_spread_acceptances()
    }

    pub fn list_provider_spread_acceptances(&self) -> Result<Vec<ProviderSpreadAcceptance>, CoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT provider_id, platform, mode, accepted, updated_at
             FROM provider_spread_acceptances ORDER BY provider_id, platform, mode",
        )?;
        let rows = stmt.query_map([], |row| Ok((
            row.get(0)?, row.get(1)?, row.get::<_, String>(2)?, row.get(3)?, row.get(4)?,
        )))?;
        rows.map(|row| {
            let (provider_id, platform, mode, accepted, updated_at) = row?;
            Ok(ProviderSpreadAcceptance {
                provider_id, platform, mode: mode.parse()?, accepted, updated_at,
            })
        }).collect()
    }

    pub fn list_stage1_checks(&self) -> Result<Vec<Stage1CheckRecord>, CoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT platform, provider_id, capability, status, notes, observed_at
             FROM stage1_checks
             ORDER BY platform ASC, provider_id ASC, capability ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        })?;

        let mut checks = Vec::new();
        for row in rows {
            let (platform, provider_id, cap_str, status_str, notes, observed_at) = row?;
            checks.push(Stage1CheckRecord {
                platform,
                provider_id,
                capability: Stage1Capability::from_str(&cap_str)?,
                status: CheckStatus::from_str(&status_str)?,
                notes,
                observed_at,
            });
        }
        Ok(checks)
    }

    pub fn save_stage1_check(
        &self,
        platform: &str,
        provider_id: &str,
        capability: Stage1Capability,
        status: CheckStatus,
        notes: &str,
    ) -> Result<Vec<Stage1CheckRecord>, CoreError> {
        let observed_at = now_utc_iso();
        self.conn.execute(
            "INSERT INTO stage1_checks (platform, provider_id, capability, status, notes, observed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(platform, provider_id, capability) DO UPDATE SET
                 status = excluded.status,
                 notes = excluded.notes,
                 observed_at = excluded.observed_at",
            params![
                platform,
                provider_id,
                capability.as_str(),
                status.as_str(),
                notes,
                observed_at
            ],
        )?;
        self.list_stage1_checks()
    }

    pub fn apply_manual_checks(
        &self,
        incoming_checks: &[Stage1CheckRecord],
        incoming_acceptances: &[ProviderSpreadAcceptance],
    ) -> Result<(Vec<Stage1CheckRecord>, Vec<ProviderSpreadAcceptance>), CoreError> {
        let tx = self.conn.unchecked_transaction()?;
        let mut current_checks = std::collections::HashMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT platform, provider_id, capability, status, notes, observed_at
                 FROM stage1_checks",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })?;
            for row in rows {
                let (platform, provider_id, cap_str, status_str, notes, observed_at) = row?;
                let rec = Stage1CheckRecord {
                    platform,
                    provider_id,
                    capability: Stage1Capability::from_str(&cap_str)?,
                    status: CheckStatus::from_str(&status_str)?,
                    notes,
                    observed_at,
                };
                current_checks.insert(
                    (
                        rec.platform.clone(),
                        rec.provider_id.clone(),
                        rec.capability.as_str().to_owned(),
                    ),
                    rec,
                );
            }
        }
        for record in incoming_checks {
            let key = (
                record.platform.clone(),
                record.provider_id.clone(),
                record.capability.as_str().to_owned(),
            );
            let should_write = match current_checks.get(&key) {
                Some(existing) => crate::sync::manual_checks::is_newer_check(record, existing),
                None => true,
            };
            if should_write {
                tx.execute(
                    "INSERT INTO stage1_checks (platform, provider_id, capability, status, notes, observed_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(platform, provider_id, capability) DO UPDATE SET
                         status = excluded.status,
                         notes = excluded.notes,
                         observed_at = excluded.observed_at",
                    params![
                        record.platform,
                        record.provider_id,
                        record.capability.as_str(),
                        record.status.as_str(),
                        record.notes,
                        record.observed_at,
                    ],
                )?;
                current_checks.insert(key, record.clone());
            }
        }

        let mut current_acceptances = std::collections::HashMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT provider_id, platform, mode, accepted, updated_at
                 FROM provider_spread_acceptances",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, bool>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?;
            for row in rows {
                let (provider_id, platform, mode_str, accepted, updated_at) = row?;
                let entry = ProviderSpreadAcceptance {
                    provider_id,
                    platform,
                    mode: mode_str.parse()?,
                    accepted,
                    updated_at,
                };
                current_acceptances.insert(
                    (
                        entry.provider_id.clone(),
                        entry.platform.clone(),
                        entry.mode.as_str().to_owned(),
                    ),
                    entry,
                );
            }
        }
        for entry in incoming_acceptances {
            let key = (
                entry.provider_id.clone(),
                entry.platform.clone(),
                entry.mode.as_str().to_owned(),
            );
            let should_write = match current_acceptances.get(&key) {
                Some(existing) => crate::sync::manual_checks::is_newer_acceptance(entry, existing),
                None => true,
            };
            if should_write {
                tx.execute(
                    "INSERT INTO provider_spread_acceptances VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(provider_id, platform, mode) DO UPDATE SET
                     accepted = excluded.accepted, updated_at = excluded.updated_at",
                    params![
                        entry.provider_id,
                        entry.platform,
                        entry.mode.as_str(),
                        entry.accepted,
                        entry.updated_at,
                    ],
                )?;
                current_acceptances.insert(key, entry.clone());
            }
        }

        tx.commit()?;
        Ok((
            self.list_stage1_checks()?,
            self.list_provider_spread_acceptances()?,
        ))
    }

    pub fn list_debug_feedback(&self) -> Result<Vec<DebugFeedbackRecord>, CoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, text, created_at, updated_at, deleted_at
             FROM debug_feedback
             WHERE deleted_at IS NULL
             ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(DebugFeedbackRecord {
                id: row.get(0)?,
                text: row.get(1)?,
                created_at: row.get(2)?,
                updated_at: row.get(3)?,
                deleted_at: row.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn list_debug_feedback_all(&self) -> Result<Vec<DebugFeedbackRecord>, CoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, text, created_at, updated_at, deleted_at
             FROM debug_feedback
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(DebugFeedbackRecord {
                id: row.get(0)?,
                text: row.get(1)?,
                created_at: row.get(2)?,
                updated_at: row.get(3)?,
                deleted_at: row.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn add_debug_feedback(
        &self,
        text: &str,
        id: Option<&str>,
    ) -> Result<Vec<DebugFeedbackRecord>, CoreError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return self.list_debug_feedback();
        }
        let now = now_utc_iso();
        let record_id = id
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("fb-{}", Uuid::new_v4()));
        self.conn.execute(
            "INSERT OR IGNORE INTO debug_feedback (id, text, created_at, updated_at, deleted_at)
             VALUES (?1, ?2, ?3, ?4, NULL)",
            params![record_id, trimmed, now, now],
        )?;
        self.list_debug_feedback()
    }

    pub fn remove_debug_feedback(&self, id: &str) -> Result<Vec<DebugFeedbackRecord>, CoreError> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return self.list_debug_feedback();
        }
        let now = now_utc_iso();
        self.conn.execute(
            "UPDATE debug_feedback
             SET deleted_at = ?2, updated_at = ?2
             WHERE id = ?1 AND deleted_at IS NULL",
            params![trimmed, now],
        )?;
        self.list_debug_feedback()
    }

    pub fn clear_debug_feedback(
        &self,
        ids: Option<&[String]>,
    ) -> Result<Vec<DebugFeedbackRecord>, CoreError> {
        let now = now_utc_iso();
        let tx = self.conn.unchecked_transaction()?;
        match ids {
            Some(targets) => {
                for id in targets {
                    let trimmed = id.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    tx.execute(
                        "UPDATE debug_feedback
                         SET deleted_at = ?2, updated_at = ?2
                         WHERE id = ?1 AND deleted_at IS NULL",
                        params![trimmed, now],
                    )?;
                }
            }
            None => {
                tx.execute(
                    "UPDATE debug_feedback
                     SET deleted_at = ?1, updated_at = ?1
                     WHERE deleted_at IS NULL",
                    params![now],
                )?;
            }
        }
        tx.commit()?;
        self.list_debug_feedback()
    }

    pub fn apply_debug_feedback(
        &self,
        incoming: &[DebugFeedbackRecord],
    ) -> Result<Vec<DebugFeedbackRecord>, CoreError> {
        let tx = self.conn.unchecked_transaction()?;
        let mut current = std::collections::HashMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT id, text, created_at, updated_at, deleted_at
                 FROM debug_feedback",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(DebugFeedbackRecord {
                    id: row.get(0)?,
                    text: row.get(1)?,
                    created_at: row.get(2)?,
                    updated_at: row.get(3)?,
                    deleted_at: row.get(4)?,
                })
            })?;
            for row in rows {
                let rec = row?;
                current.insert(rec.id.clone(), rec);
            }
        }
        for record in incoming {
            if record.id.trim().is_empty() {
                continue;
            }
            let should_write = match current.get(&record.id) {
                Some(existing) => crate::sync::feedback::is_newer_feedback(record, existing),
                None => true,
            };
            if should_write {
                tx.execute(
                    "INSERT INTO debug_feedback (id, text, created_at, updated_at, deleted_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(id) DO UPDATE SET
                         text = excluded.text,
                         created_at = excluded.created_at,
                         updated_at = excluded.updated_at,
                         deleted_at = excluded.deleted_at",
                    params![
                        record.id,
                        record.text,
                        record.created_at,
                        record.updated_at,
                        record.deleted_at,
                    ],
                )?;
                current.insert(record.id.clone(), record.clone());
            }
        }
        tx.commit()?;
        self.list_debug_feedback()
    }

    pub fn get_source(&self, source_id: &str) -> Result<Option<SourceRecord>, CoreError> {
        let row = self
            .conn
            .query_row(
                "SELECT source_id, edition_id, work_id, provider_id, identity_key, title, author, url,
                        language, file_hash, file_size, edition_label, detected_direction, direction_pref,
                        page_turn_direction, dav_account_id, dav_href, content_missing, metadata_placeholder, dav_etag
                 FROM sources
                 WHERE source_id = ?1",
                params![source_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, Option<String>>(8)?,
                        row.get::<_, Option<String>>(9)?,
                        row.get::<_, Option<i64>>(10)?,
                        row.get::<_, Option<String>>(11)?,
                        row.get::<_, Option<String>>(12)?,
                        row.get::<_, String>(13)?,
                        row.get::<_, String>(14)?,
                        row.get::<_, Option<String>>(15)?,
                        row.get::<_, Option<String>>(16)?,
                        row.get::<_, bool>(17)?,
                        row.get::<_, bool>(18)?,
                        row.get::<_, Option<String>>(19)?,
                    ))
                },
            )
            .optional()?;

        let Some((
            sid,
            edition_id,
            work_id,
            provider_id,
            identity_key,
            title,
            author,
            url,
            language,
            file_hash,
            file_size,
            edition_label,
            detected_dir_str,
            dir_str,
            page_turn_str,
            dav_account_id,
            dav_href,
            content_missing,
            metadata_placeholder,
            dav_etag,
        )) = row
        else {
            return Ok(None);
        };

        let detected_direction = detected_dir_str
            .as_deref()
            .map(ReadingDirection::from_str)
            .transpose()?;
        let position = self.load_position(&sid)?;
        let dav_aliases = self.load_dav_aliases(&sid)?;
        Ok(Some(SourceRecord {
            source_id: sid,
            edition_id,
            work_id,
            provider_id,
            identity_key,
            title,
            author,
            url,
            language,
            file_hash,
            file_size: file_size.and_then(|v| u64::try_from(v).ok()),
            edition_label,
            detected_direction,
            direction_pref: ReadingDirection::from_str(&dir_str)?,
            page_turn_direction: PageTurnDirection::from_str(&page_turn_str).unwrap_or_default(),
            dav_account_id,
            dav_href,
            dav_etag,
            dav_aliases,
            content_missing,
            metadata_placeholder,
            position,
        }))
    }

    fn load_dav_aliases(&self, source_id: &str) -> Result<Vec<DavSourceAlias>, CoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT account_id, href FROM dav_source_aliases WHERE source_id = ?1 ORDER BY account_id ASC, href ASC",
        )?;
        let rows = stmt.query_map([source_id], |row| {
            Ok(DavSourceAlias {
                account_id: row.get(0)?,
                href: row.get(1)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    fn load_position(&self, source_id: &str) -> Result<Option<SourcePosition>, CoreError> {
        let row = self
            .conn
            .query_row(
                "SELECT chapter_id, chapter_title, url, paragraph_index, char_offset,
                        first_line_snippet, kindle_location, epub_cfi, page_number, page_ratio,
                        content_hash, precision, direction, spread_mode, updated_at
                 FROM source_positions
                 WHERE source_id = ?1",
                params![source_id],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<u32>>(3)?,
                        row.get::<_, Option<u32>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, Option<String>>(7)?,
                        row.get::<_, Option<u32>>(8)?,
                        row.get::<_, Option<f64>>(9)?,
                        row.get::<_, Option<String>>(10)?,
                        row.get::<_, String>(11)?,
                        row.get::<_, String>(12)?,
                        row.get::<_, String>(13)?,
                        row.get::<_, String>(14)?,
                    ))
                },
            )
            .optional()?;

        let Some((
            chapter_id,
            chapter_title,
            url,
            paragraph_index,
            char_offset,
            first_line_snippet,
            kindle_location,
            epub_cfi,
            page_number,
            page_ratio,
            content_hash,
            precision_str,
            direction_str,
            spread_str,
            updated_at,
        )) = row
        else {
            return Ok(None);
        };

        Ok(Some(SourcePosition {
            chapter_id,
            chapter_title,
            url,
            paragraph_index,
            char_offset,
            first_line_snippet,
            kindle_location,
            epub_cfi,
            page_number,
            page_ratio,
            content_hash,
            precision: PositionPrecision::from_str(&precision_str)?,
            direction: ReadingDirection::from_str(&direction_str)?,
            spread_mode: SpreadMode::from_str(&spread_str)?,
            updated_at,
        }))
    }

    fn load_tags(&self, sql: &str) -> Result<HashMap<String, Vec<String>>, CoreError> {
        let mut tags = HashMap::<String, Vec<String>>::new();
        let mut stmt = self.conn.prepare(sql)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            tags.entry(row.get(0)?).or_default().push(row.get(1)?);
        }
        Ok(tags)
    }

    pub fn list_works(&self) -> Result<Vec<WorkSummary>, CoreError> {
        let mut pos_stmt = self.conn.prepare(
            "SELECT source_id, chapter_id, chapter_title, url, paragraph_index, char_offset,
                    first_line_snippet, kindle_location, epub_cfi, page_number, page_ratio,
                    content_hash, precision, direction, spread_mode, updated_at
             FROM source_positions",
        )?;
        let pos_rows = pos_stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<u32>>(4)?,
                row.get::<_, Option<u32>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<u32>>(9)?,
                row.get::<_, Option<f64>>(10)?,
                row.get::<_, Option<String>>(11)?,
                row.get::<_, String>(12)?,
                row.get::<_, String>(13)?,
                row.get::<_, String>(14)?,
                row.get::<_, String>(15)?,
            ))
        })?;

        let mut positions_by_source: HashMap<String, SourcePosition> = HashMap::new();
        for row in pos_rows {
            let (
                source_id,
                chapter_id,
                chapter_title,
                url,
                paragraph_index,
                char_offset,
                first_line_snippet,
                kindle_location,
                epub_cfi,
                page_number,
                page_ratio,
                content_hash,
                precision_str,
                direction_str,
                spread_str,
                updated_at,
            ) = row?;
            positions_by_source.insert(
                source_id,
                SourcePosition {
                    chapter_id,
                    chapter_title,
                    url,
                    paragraph_index,
                    char_offset,
                    first_line_snippet,
                    kindle_location,
                    epub_cfi,
                    page_number,
                    page_ratio,
                    content_hash,
                    precision: PositionPrecision::from_str(&precision_str)?,
                    direction: ReadingDirection::from_str(&direction_str)?,
                    spread_mode: SpreadMode::from_str(&spread_str)?,
                    updated_at,
                },
            );
        }

        let mut aliases_by_source: HashMap<String, Vec<DavSourceAlias>> = HashMap::new();
        {
            let mut alias_stmt = self.conn.prepare(
                "SELECT source_id, account_id, href FROM dav_source_aliases ORDER BY account_id ASC, href ASC",
            )?;
            let alias_rows = alias_stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    DavSourceAlias {
                        account_id: row.get(1)?,
                        href: row.get(2)?,
                    },
                ))
            })?;
            for row in alias_rows {
                let (sid, alias) = row?;
                aliases_by_source.entry(sid).or_default().push(alias);
            }
        }

        let mut src_stmt = self.conn.prepare(
            "SELECT source_id, edition_id, work_id, provider_id, identity_key, title, author, url,
                    language, file_hash, file_size, edition_label, detected_direction, direction_pref,
                    page_turn_direction, dav_account_id, dav_href, content_missing, metadata_placeholder, dav_etag
             FROM sources
             ORDER BY created_at ASC, source_id ASC",
        )?;
        let src_rows = src_stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<i64>>(10)?,
                row.get::<_, Option<String>>(11)?,
                row.get::<_, Option<String>>(12)?,
                row.get::<_, String>(13)?,
                row.get::<_, String>(14)?,
                row.get::<_, Option<String>>(15)?,
                row.get::<_, Option<String>>(16)?,
                row.get::<_, bool>(17)?,
                row.get::<_, bool>(18)?,
                row.get::<_, Option<String>>(19)?,
            ))
        })?;

        let mut sources_by_edition: HashMap<String, Vec<SourceRecord>> = HashMap::new();
        for row in src_rows {
            let (
                source_id,
                edition_id,
                work_id,
                provider_id,
                identity_key,
                title,
                author,
                url,
                language,
                file_hash,
                file_size,
                edition_label,
                detected_dir_str,
                dir_str,
                page_turn_str,
                dav_account_id,
                dav_href,
                content_missing,
                metadata_placeholder,
                dav_etag,
            ) = row?;
            let position = positions_by_source.remove(&source_id);
            let dav_aliases = aliases_by_source.remove(&source_id).unwrap_or_default();
            let detected_direction = detected_dir_str
                .as_deref()
                .map(ReadingDirection::from_str)
                .transpose()?;
            sources_by_edition
                .entry(edition_id.clone())
                .or_default()
                .push(SourceRecord {
                    source_id,
                    edition_id,
                    work_id,
                    provider_id,
                    identity_key,
                    title,
                    author,
                    url,
                    language,
                    file_hash,
                    file_size: file_size.and_then(|v| u64::try_from(v).ok()),
                    edition_label,
                    detected_direction,
                    direction_pref: ReadingDirection::from_str(&dir_str)?,
                    page_turn_direction: PageTurnDirection::from_str(&page_turn_str).unwrap_or_default(),
                    dav_account_id,
                    dav_href,
                    dav_etag,
                    dav_aliases,
                    content_missing,
                    metadata_placeholder,
                    position,
                });
        }

        let mut ed_stmt = self.conn.prepare(
            "SELECT edition_id, work_id, label
             FROM editions
             ORDER BY sort_order ASC, created_at ASC, edition_id ASC",
        )?;
        let ed_rows = ed_stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;

        let mut editions_by_work: HashMap<String, Vec<EditionSummary>> = HashMap::new();
        for row in ed_rows {
            let (edition_id, work_id, label) = row?;
            let sources = sources_by_edition.remove(&edition_id).unwrap_or_default();
            editions_by_work
                .entry(work_id.clone())
                .or_default()
                .push(EditionSummary {
                    edition_id,
                    work_id,
                    label,
                    sources,
                });
        }

        let mut work_tags = self.load_tags(
            "SELECT l.work_id, t.name
             FROM shelf_tag_links l
             JOIN tags t ON t.tag_id = l.tag_id
             WHERE l.deleted = 0 AND l.work_id IS NOT NULL
             ORDER BY l.rowid",
        )?;
        let series_tags = self.load_tags(
            "SELECT l.series_id, t.name
             FROM shelf_tag_links l
             JOIN tags t ON t.tag_id = l.tag_id
             WHERE l.deleted = 0 AND l.series_id IS NOT NULL
             ORDER BY l.rowid",
        )?;
        let mut series_id_by_name = HashMap::<String, String>::new();
        {
            let mut series_stmt = self.conn.prepare(
                "SELECT series_id, name FROM series ORDER BY updated_at DESC, series_id ASC",
            )?;
            let mut rows = series_stmt.query([])?;
            while let Some(row) = rows.next()? {
                let sid: String = row.get(0)?;
                let name: String = row.get(1)?;
                series_id_by_name.entry(trim_key(&name).to_string()).or_insert(sid);
            }
        }
        let mut work_stmt = self.conn.prepare(
            "SELECT w.work_id, w.title, w.author, w.status, w.last_read_source_id, w.last_read_at,
                    w.series_id, COALESCE(s.name, w.series_name), w.volume_number,
                    w.cover_path, w.cover_sha256, w.cover_mime
             FROM works w
             LEFT JOIN series s ON s.series_id = w.series_id
             ORDER BY COALESCE(w.last_read_at, w.updated_at) DESC, w.created_at ASC, w.work_id ASC",
        )?;
        let work_rows = work_stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, Option<String>>(11)?,
            ))
        })?;

        let mut works = Vec::new();
        for row in work_rows {
            let (
                work_id,
                title,
                author,
                status_str,
                last_read_source_id,
                last_read_at,
                series_id,
                series_name,
                volume_number,
                cover_path,
                cover_sha256,
                cover_mime,
            ) = row?;
            let editions = editions_by_work.remove(&work_id).unwrap_or_default();
            let cover_url = self.cover_url_prefix.as_deref().and_then(|prefix| {
                let sha = cover_sha256.as_deref().filter(|value| is_valid_sha256_hex(value))?;
                let ext = cover_mime.as_deref().and_then(cover_extension_for_mime)?;
                let path = cover_path.as_deref()?;
                let expected = self.data_dir.as_ref()?.join("covers").join(format!("{sha}.{ext}"));
                if Path::new(path) == expected.as_path() && expected.is_file() {
                    Some(format!("{prefix}/{sha}.{ext}"))
                } else {
                    None
                }
            });
            let cover_data_url = if cover_url.is_some() {
                None
            } else {
                cover_path.as_deref().and_then(|path| {
                    let bytes = fs::read(path).ok()?;
                    let mime = Path::new(path)
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .and_then(cover_mime_for_extension)?;
                    Some(format!("data:{mime};base64,{}", BASE64_STANDARD.encode(bytes)))
                })
            };
            let cover_sha256 = cover_sha256.filter(|value| is_valid_sha256_hex(value));
            let normalized_series_name = series_name
                .as_deref()
                .map(trim_key)
                .filter(|name| !name.is_empty())
                .map(ToOwned::to_owned);
            let resolved_series_id = series_id.or_else(|| {
                normalized_series_name
                    .as_deref()
                    .and_then(|name| series_id_by_name.get(name).cloned())
            });
            works.push(WorkSummary {
                volume_tags: work_tags.remove(&work_id).unwrap_or_default(),
                series_tags: resolved_series_id
                    .as_deref()
                    .and_then(|sid| series_tags.get(sid))
                    .cloned()
                    .unwrap_or_default(),
                work_id,
                title,
                author,
                status: WorkStatus::from_str(&status_str)?,
                editions,
                last_read_source_id,
                last_read_at,
                series_id: resolved_series_id,
                series_name: normalized_series_name,
                volume_number,
                cover_data_url,
                cover_url,
                cover_sha256,
            });
        }
        Ok(works)
    }

    pub fn update_work_details(
        &self,
        work_id: &str,
        title: &str,
        author: &str,
        series_name: &str,
        volume_number: &str,
        status: Option<WorkStatus>,
    ) -> Result<Vec<WorkSummary>, CoreError> {
        let title = trim_key(title);
        if title.is_empty() {
            return Err(CoreError::BlankWorkTitle);
        }
        let now = now_utc_iso();
        let tx = Transaction::new_unchecked(&self.conn, rusqlite::TransactionBehavior::Immediate)?;
        link_unlinked_work_series_tx(&tx, &now)?;
        let changed = tx.execute(
            "UPDATE works SET title = ?1, author = ?2,
             volume_number = NULLIF(?3, ''), status = COALESCE(?4, status), updated_at = ?5
             WHERE work_id = ?6",
            params![
                title,
                trim_key(author),
                trim_key(volume_number),
                status.map(WorkStatus::as_str),
                now,
                work_id,
            ],
        )?;
        if changed == 0 {
            return Err(CoreError::NotFound(format!("work '{work_id}'")));
        }
        set_work_series_tx(&tx, work_id, series_name, &now)?;
        tx.commit()?;
        self.list_works()
    }

    pub fn rename_series(
        &self,
        series_id: &str,
        new_name: &str,
    ) -> Result<Vec<WorkSummary>, CoreError> {
        let new_name = trim_key(new_name);
        if new_name.is_empty() {
            return Err(CoreError::BlankSeriesName);
        }
        let now = now_utc_iso();
        let tx = Transaction::new_unchecked(&self.conn, rusqlite::TransactionBehavior::Immediate)?;
        link_unlinked_work_series_tx(&tx, &now)?;
        let current_name: String = tx
            .query_row(
                "SELECT name FROM series WHERE series_id = ?1",
                [series_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| CoreError::NotFound(format!("series '{series_id}'")))?;
        if trim_key(&current_name) == new_name {
            tx.execute(
                "UPDATE series SET name = ?1, updated_at = ?2 WHERE series_id = ?3",
                params![new_name, now, series_id],
            )?;
            tx.execute(
                "UPDATE works SET series_name = ?1 WHERE series_id = ?2",
                params![new_name, series_id],
            )?;
            tx.commit()?;
            return self.list_works();
        }
        let existing_target: Option<String> = tx
            .query_row(
                "SELECT series_id FROM series WHERE name = ?1 AND series_id <> ?2
                 ORDER BY updated_at DESC, series_id ASC LIMIT 1",
                params![new_name, series_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(target_sid) = existing_target {
            merge_series_tags_tx(&tx, series_id, &target_sid, &now)?;
            tx.execute(
                "UPDATE works SET series_id = ?1, series_name = ?2, series_updated_at = ?3, updated_at = ?3
                 WHERE series_id = ?4",
                params![target_sid, new_name, now, series_id],
            )?;
            tx.execute("DELETE FROM series WHERE series_id = ?1", [series_id])?;
            tx.execute(
                "INSERT OR REPLACE INTO series_tombstones(series_id, updated_at) VALUES (?1, ?2)",
                params![series_id, now],
            )?;
        } else {
            tx.execute(
                "UPDATE series SET name = ?1, updated_at = ?2 WHERE series_id = ?3",
                params![new_name, now, series_id],
            )?;
            tx.execute(
                "UPDATE works SET series_name = ?1, series_updated_at = ?2, updated_at = ?2 WHERE series_id = ?3",
                params![new_name, now, series_id],
            )?;
        }
        tx.commit()?;
        self.list_works()
    }

    pub fn set_shelf_tags(
        &mut self,
        work_id: &str,
        scope: ShelfTagScope,
        tags: &[String],
    ) -> Result<Vec<WorkSummary>, CoreError> {
        let now = now_utc_iso();
        let tx = self.conn.transaction()?;
        link_unlinked_work_series_tx(&tx, &now)?;
        let normalized_tags = normalize_shelf_tags(tags);
        let mut desired_link_keys = HashSet::<String>::new();

        match scope {
            ShelfTagScope::SeriesId(ref target_series_id) => {
                let series_id = trim_key(target_series_id);
                let exists: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM series WHERE series_id = ?1)",
                    [series_id],
                    |row| row.get(0),
                )?;
                if !exists {
                    return Err(CoreError::NotFound(format!("series '{series_id}'")));
                }
                if !work_id.is_empty() {
                    let work_series_id: Option<Option<String>> = tx
                        .query_row(
                            "SELECT series_id FROM works WHERE work_id = ?1",
                            [work_id],
                            |row| row.get(0),
                        )
                        .optional()?;
                    match work_series_id {
                        None => return Err(CoreError::NotFound(format!("work '{work_id}'"))),
                        Some(Some(ref current_sid)) if current_sid == series_id => {}
                        _ => return Err(CoreError::NotFound(format!("series '{series_id}'"))),
                    }
                }
                for tag_name in &normalized_tags {
                    let tag_id = ensure_tag_tx(&tx, tag_name, &now)?;
                    let link_key = tag_link_key(Some(series_id), None, &tag_id);
                    desired_link_keys.insert(link_key.clone());
                    tx.execute(
                        "INSERT INTO shelf_tag_links(link_key, series_id, work_id, tag_id, updated_at, deleted)
                         VALUES (?1, ?2, NULL, ?3, ?4, 0)
                         ON CONFLICT(link_key) DO UPDATE SET
                             updated_at = CASE WHEN deleted = 1 THEN excluded.updated_at ELSE updated_at END,
                             deleted = 0",
                        params![link_key, series_id, tag_id, now],
                    )?;
                }
                let mut existing_stmt = tx.prepare(
                    "SELECT link_key FROM shelf_tag_links WHERE series_id = ?1 AND deleted = 0",
                )?;
                let existing_keys: Vec<String> = existing_stmt
                    .query_map([series_id], |row| row.get(0))?
                    .collect::<Result<_, _>>()?;
                drop(existing_stmt);
                for key in existing_keys {
                    if !desired_link_keys.contains(&key) {
                        tx.execute(
                            "UPDATE shelf_tag_links SET deleted = 1, updated_at = ?1 WHERE link_key = ?2",
                            params![now, key],
                        )?;
                    }
                }
            }
            ShelfTagScope::Volume => {
                let exists: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM works WHERE work_id = ?1)",
                    [work_id],
                    |row| row.get(0),
                )?;
                if !exists {
                    return Err(CoreError::NotFound(format!("work '{work_id}'")));
                }
                for tag_name in &normalized_tags {
                    let tag_id = ensure_tag_tx(&tx, tag_name, &now)?;
                    let link_key = tag_link_key(None, Some(work_id), &tag_id);
                    desired_link_keys.insert(link_key.clone());
                    tx.execute(
                        "INSERT INTO shelf_tag_links(link_key, series_id, work_id, tag_id, updated_at, deleted)
                         VALUES (?1, NULL, ?2, ?3, ?4, 0)
                         ON CONFLICT(link_key) DO UPDATE SET
                             updated_at = CASE WHEN deleted = 1 THEN excluded.updated_at ELSE updated_at END,
                             deleted = 0",
                        params![link_key, work_id, tag_id, now],
                    )?;
                }
                let mut existing_stmt = tx.prepare(
                    "SELECT link_key FROM shelf_tag_links WHERE work_id = ?1 AND deleted = 0",
                )?;
                let existing_keys: Vec<String> = existing_stmt
                    .query_map([work_id], |row| row.get(0))?
                    .collect::<Result<_, _>>()?;
                drop(existing_stmt);
                for key in existing_keys {
                    if !desired_link_keys.contains(&key) {
                        tx.execute(
                            "UPDATE shelf_tag_links SET deleted = 1, updated_at = ?1 WHERE link_key = ?2",
                            params![now, key],
                        )?;
                    }
                }
            }
        }
        tx.commit()?;
        self.list_works()
    }

    pub fn set_work_status(
        &self,
        work_id: &str,
        status: WorkStatus,
    ) -> Result<Vec<WorkSummary>, CoreError> {
        let now = now_utc_iso();
        let changed = self.conn.execute(
            "UPDATE works SET status = ?1, updated_at = ?2 WHERE work_id = ?3",
            params![status.as_str(), now, work_id],
        )?;
        if changed == 0 {
            return Err(CoreError::NotFound(format!("work '{work_id}'")));
        }
        self.list_works()
    }

    pub fn upsert_source_and_position(
        &mut self,
        input: UpsertSourceInput,
    ) -> Result<Vec<WorkSummary>, CoreError> {
        self.upsert_source_with_dav_binding(input, None)
    }

    pub fn upsert_source_with_dav_binding(
        &mut self,
        input: UpsertSourceInput,
        binding: Option<(&str, &str)>,
    ) -> Result<Vec<WorkSummary>, CoreError> {
        let tx = self.conn.transaction()?;
        let now = now_utc_iso();

        let existing_source = find_existing_source(&tx, &input)?;
        let relation = input.relation.unwrap_or(SourceRelation::Separate);

        let (source_id, final_work_id) = match existing_source {
            Some(existing) => {
                let direction_pref = input.direction_pref.unwrap_or(existing.direction_pref);
                let page_turn_direction = input
                    .page_turn_direction
                    .unwrap_or(existing.page_turn_direction);
                let new_title = if input.title.trim().is_empty() {
                    existing.title.clone()
                } else {
                    input.title.trim().to_string()
                };
                let new_author = if input.author.trim().is_empty() {
                    existing.author.clone()
                } else {
                    input.author.trim().to_string()
                };
                let new_url = if input.url.trim().is_empty() {
                    existing.url.clone()
                } else {
                    input.url.trim().to_string()
                };
                let new_lang = input
                    .language
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or(existing.language.clone());
                let new_file_hash = input
                    .file_hash
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or(existing.file_hash.clone());
                let new_file_size = input.file_size.or(existing.file_size);
                let new_edition_label = input
                    .edition_label
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or(existing.edition_label.clone());
                let new_detected_dir = input.detected_direction.or(existing.detected_direction);

                let target_work_move = input
                    .target_work_id
                    .as_deref()
                    .filter(|tid| !tid.is_empty() && *tid != existing.work_id)
                    .filter(|_| matches!(relation, SourceRelation::SameEdition | SourceRelation::Translation));

                if let Some(target_wid) = target_work_move {
                    let old_work_status = get_work_status_tx(&tx, &existing.work_id)?;
                    let target_work_status = get_work_status_tx(&tx, target_wid)?;
                    let mut merged_status = old_work_status.max(target_work_status);
                    if input.position.is_some() || !input.provider_id.starts_with("local-") {
                        merged_status = merged_status.max(WorkStatus::Reading);
                    }

                    let dest_edition_id = resolve_or_create_edition_tx(
                        &tx,
                        target_wid,
                        relation,
                        new_lang.as_deref(),
                        new_edition_label.as_deref(),
                        &input.provider_id,
                        &now,
                    )?;

                    tx.execute(
                        "UPDATE sources
                         SET edition_id = ?1, work_id = ?2, provider_id = ?3, identity_key = ?4,
                             title = ?5, author = ?6, url = ?7, language = ?8,
                             file_hash = ?9, file_size = ?10, edition_label = ?11, detected_direction = ?12,
                             direction_pref = ?13, page_turn_direction = ?14, updated_at = ?15,
                             content_missing = CASE WHEN ?7 <> '' THEN 0 ELSE content_missing END
                         WHERE source_id = ?16",
                        params![
                            dest_edition_id,
                            target_wid,
                            input.provider_id,
                            input.identity_key,
                            new_title,
                            new_author,
                            new_url,
                            new_lang,
                            new_file_hash,
                            new_file_size.and_then(|v| i64::try_from(v).ok()),
                            new_edition_label,
                            new_detected_dir.map(|d| d.as_str()),
                            direction_pref.as_str(),
                            page_turn_direction.as_str(),
                            now,
                            existing.source_id,
                        ],
                    )?;

                    tx.execute(
                        "UPDATE works SET status = ?1, updated_at = ?2 WHERE work_id = ?3",
                        params![merged_status.as_str(), now, target_wid],
                    )?;

                    cleanup_work_and_edition_tx(&tx, &existing.work_id, &existing.edition_id, target_wid, &now)?;
                    (existing.source_id, target_wid.to_string())
                } else {
                    tx.execute(
                        "UPDATE sources
                         SET provider_id = ?1, identity_key = ?2, title = ?3, author = ?4,
                             url = ?5, language = ?6,
                             file_hash = ?7, file_size = ?8, edition_label = ?9, detected_direction = ?10,
                             direction_pref = ?11, page_turn_direction = ?12, updated_at = ?13,
                             content_missing = CASE WHEN ?5 <> '' THEN 0 ELSE content_missing END
                         WHERE source_id = ?14",
                        params![
                            input.provider_id,
                            input.identity_key,
                            new_title,
                            new_author,
                            new_url,
                            new_lang,
                            new_file_hash,
                            new_file_size.and_then(|v| i64::try_from(v).ok()),
                            new_edition_label,
                            new_detected_dir.map(|d| d.as_str()),
                            direction_pref.as_str(),
                            page_turn_direction.as_str(),
                            now,
                            existing.source_id,
                        ],
                    )?;

                    let cur_status = get_work_status_tx(&tx, &existing.work_id)?;
                    let next_status = if input.position.is_some() || !input.provider_id.starts_with("local-") {
                        cur_status.max(WorkStatus::Reading)
                    } else {
                        cur_status
                    };
                    tx.execute(
                        "UPDATE works SET status = ?1, updated_at = ?2 WHERE work_id = ?3",
                        params![next_status.as_str(), now, existing.work_id],
                    )?;

                    (existing.source_id, existing.work_id)
                }
            }
            None => {
                let source_id = input
                    .source_id
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                let direction_pref = input.direction_pref.unwrap_or(ReadingDirection::VerticalRl);
                let page_turn_direction = input.page_turn_direction.unwrap_or_default();
                let clean_title = input.title.trim().to_string();
                let clean_author = input.author.trim().to_string();
                let clean_url = input.url.trim().to_string();
                let clean_lang = input.language.clone().filter(|s| !s.trim().is_empty());
                let clean_hash = input.file_hash.clone().filter(|s| !s.trim().is_empty());
                let clean_edition_label = input.edition_label.clone().filter(|s| !s.trim().is_empty());
                let initial_status = if input.position.is_some() || !input.provider_id.starts_with("local-") {
                    WorkStatus::Reading
                } else {
                    WorkStatus::Unread
                };

                let attach_work_id = input
                    .target_work_id
                    .as_deref()
                    .filter(|tid| !tid.is_empty())
                    .filter(|_| matches!(relation, SourceRelation::SameEdition | SourceRelation::Translation));

                let (work_id, edition_id) = if let Some(target_wid) = attach_work_id {
                    let target_status = get_work_status_tx(&tx, target_wid)?;
                    let merged_status = target_status.max(initial_status);
                    tx.execute(
                        "UPDATE works SET status = ?1, updated_at = ?2 WHERE work_id = ?3",
                        params![merged_status.as_str(), now, target_wid],
                    )?;
                    let ed_id = resolve_or_create_edition_tx(
                        &tx,
                        target_wid,
                        relation,
                        clean_lang.as_deref(),
                        clean_edition_label.as_deref(),
                        &input.provider_id,
                        &now,
                    )?;
                    (target_wid.to_string(), ed_id)
                } else {
                    let wid = Uuid::new_v4().to_string();
                    tx.execute(
                        "INSERT INTO works (work_id, title, author, status, last_read_source_id, last_read_at, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        params![
                            wid,
                            clean_title,
                            clean_author,
                            initial_status.as_str(),
                            source_id,
                            now,
                            now,
                            now
                        ],
                    )?;
                    let ed_id = Uuid::new_v4().to_string();
                    let label = clean_edition_label
                        .clone()
                        .or_else(|| clean_lang.clone())
                        .unwrap_or_else(|| "原版".to_string());
                    tx.execute(
                        "INSERT INTO editions (edition_id, work_id, label, language, sort_order, created_at)
                         VALUES (?1, ?2, ?3, ?4, 0, ?5)",
                        params![ed_id, wid, label, clean_lang, now],
                    )?;
                    (wid, ed_id)
                };

                tx.execute(
                    "INSERT INTO sources (
                        source_id, edition_id, work_id, provider_id, identity_key,
                        title, author, url, language, file_hash, file_size, edition_label,
                        detected_direction, direction_pref, page_turn_direction, created_at, updated_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
                    params![
                        source_id,
                        edition_id,
                        work_id,
                        input.provider_id,
                        input.identity_key,
                        clean_title,
                        clean_author,
                        clean_url,
                        clean_lang,
                        clean_hash,
                        input.file_size.and_then(|v| i64::try_from(v).ok()),
                        clean_edition_label,
                        input.detected_direction.map(|d| d.as_str()),
                        direction_pref.as_str(),
                        page_turn_direction.as_str(),
                        now,
                        now,
                    ],
                )?;

                (source_id, work_id)
            }
        };

        if let Some((account, href)) = binding {
            stage3::write_cached_dav_binding(&tx, &source_id, account, href, input.file_hash.as_deref())?;
            tx.execute("UPDATE sources SET content_missing=0 WHERE source_id=?1", [&source_id])?;
        }

        // Metadata-only writes leave the last anchor and its timestamp intact.
        if let Some(pos) = input.position {
            upsert_position_tx(&tx, &source_id, &final_work_id, &pos, &now)?;
        } else {
            recompute_work_last_read_tx(&tx, &final_work_id, Some(&source_id), &now)?;
        }

        if let Some(series_raw) = input
            .series_name
            .as_deref()
            .map(trim_key)
            .filter(|value| !value.is_empty())
        {
            let current_series: Option<String> = tx
                .query_row(
                    "SELECT series_id FROM works WHERE work_id = ?1",
                    [&final_work_id],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
            if current_series.is_none() {
                set_work_series_tx(&tx, &final_work_id, series_raw, &now)?;
            }
        }
        tx.execute(
            "UPDATE works SET
                volume_number = COALESCE(?1, volume_number),
                updated_at = ?2
             WHERE work_id = ?3",
            params![
                input.volume_number.as_deref().map(trim_key).filter(|value| !value.is_empty()),
                now,
                final_work_id,
            ],
        )?;
        tx.commit()?;
        let cover_data_url = input.cover_data_url.or_else(|| {
            (input.provider_id == "local-epub")
                .then(|| crate::local::extract_epub_cover(Path::new(&input.url)))?
                .map(|(bytes, mime)| format!("data:{mime};base64,{}", BASE64_STANDARD.encode(bytes)))
        });
        if let Some(cover_data_url) = cover_data_url {
            let (stored, mut temp_cover) = self.write_cover(&final_work_id, &cover_data_url)?;
            let tx = Transaction::new_unchecked(&self.conn, rusqlite::TransactionBehavior::Immediate)?;
            let old_cover_path: Option<String> = tx
                .query_row(
                    "SELECT cover_path FROM works WHERE work_id = ?1",
                    [&final_work_id],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
            let cover_ts = now_utc_iso();
            tx.execute(
                "UPDATE works SET cover_path = ?1, cover_sha256 = ?2, cover_mime = ?3, cover_updated_at = ?4 WHERE work_id = ?5",
                params![
                    stored.path.to_string_lossy().into_owned(),
                    stored.sha256,
                    stored.mime,
                    cover_ts,
                    final_work_id
                ],
            )?;
            tx.commit()?;
            temp_cover.0.take();
            self.cleanup_unused_cover(old_cover_path.as_deref());
        }
        self.list_works()
    }

    pub fn detach_source(&mut self, source_id: &str) -> Result<Vec<WorkSummary>, CoreError> {
        let tx = self.conn.transaction()?;
        let now = now_utc_iso();

        let source_row = tx
            .query_row(
                "SELECT edition_id, work_id, title, author, language FROM sources WHERE source_id = ?1",
                params![source_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()?;

        let Some((old_edition_id, old_work_id, src_title, src_author, src_lang)) = source_row else {
            return Err(CoreError::NotFound(format!("source '{source_id}'")));
        };

        let work_source_count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM sources WHERE work_id = ?1",
            params![old_work_id],
            |row| row.get(0),
        )?;

        if work_source_count <= 1 {
            tx.commit()?;
            return self.list_works();
        }

        let inherited_status = get_work_status_tx(&tx, &old_work_id)?;
        let pos_updated_at: Option<String> = tx
            .query_row(
                "SELECT updated_at FROM source_positions WHERE source_id = ?1",
                params![source_id],
                |row| row.get(0),
            )
            .optional()?;

        let new_work_id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO works (work_id, title, author, status, last_read_source_id, last_read_at, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                new_work_id,
                src_title,
                src_author,
                inherited_status.as_str(),
                source_id,
                pos_updated_at.as_deref().unwrap_or(&now),
                now,
                now
            ],
        )?;

        let old_edition_label: Option<String> = tx
            .query_row(
                "SELECT label FROM editions WHERE edition_id = ?1",
                params![old_edition_id],
                |row| row.get(0),
            )
            .optional()?;

        let new_edition_id = Uuid::new_v4().to_string();
        let new_label = src_lang
            .clone()
            .or(old_edition_label)
            .unwrap_or_else(|| "原版".to_string());

        tx.execute(
            "INSERT INTO editions (edition_id, work_id, label, language, sort_order, created_at)
             VALUES (?1, ?2, ?3, ?4, 0, ?5)",
            params![new_edition_id, new_work_id, new_label, src_lang, now],
        )?;

        tx.execute(
            "UPDATE sources SET work_id = ?1, edition_id = ?2, updated_at = ?3 WHERE source_id = ?4",
            params![new_work_id, new_edition_id, now, source_id],
        )?;

        cleanup_work_and_edition_tx(&tx, &old_work_id, &old_edition_id, &new_work_id, &now)?;

        tx.commit()?;
        self.list_works()
    }

    pub fn delete_source(&mut self, source_id: &str) -> Result<ShelfDeleteOutcome, CoreError> {
        let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let now = now_utc_iso();
        let row: Option<(String, String, String, Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT edition_id, work_id, url, dav_account_id, dav_href FROM sources WHERE source_id = ?1",
                params![source_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )
            .optional()?;
        let Some((edition_id, work_id, url, dav_account_id, dav_href)) = row else {
            return Err(CoreError::NotFound(format!("source '{source_id}'")));
        };
        let mut removed_dav_bindings: Vec<(String, String)> = Vec::new();
        if let (Some(acc), Some(href)) = (dav_account_id, dav_href) {
            let trimmed = href.trim_start_matches('/');
            if !acc.trim().is_empty() && !trimmed.is_empty() {
                removed_dav_bindings.push((acc, trimmed.to_owned()));
            }
        }
        {
            let mut stmt = tx.prepare(
                "SELECT account_id, href FROM dav_source_aliases WHERE source_id = ?1",
            )?;
            let aliases = stmt.query_map([source_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for alias in aliases {
                let (acc, href) = alias?;
                let trimmed = href.trim_start_matches('/').to_owned();
                if !acc.trim().is_empty() && !trimmed.is_empty() && !removed_dav_bindings.iter().any(|(a, h)| a == &acc && h == &trimmed) {
                    removed_dav_bindings.push((acc, trimmed));
                }
            }
        }
        let work_cover: Option<String> = tx
            .query_row("SELECT cover_path FROM works WHERE work_id = ?1", [&work_id], |r| r.get(0))
            .optional()?
            .flatten();
        let old_series_id: Option<String> = tx
            .query_row("SELECT series_id FROM works WHERE work_id = ?1", [&work_id], |r| r.get(0))
            .optional()?
            .flatten();

        tx.execute("DELETE FROM sources WHERE source_id = ?1", [source_id])?;
        tx.execute(
            "INSERT OR REPLACE INTO deleted_entities VALUES ('source', ?1, ?2)",
            params![source_id, now],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO deleted_entities VALUES ('position', ?1, ?2)",
            params![source_id, now],
        )?;

        let edition_sources: i64 = tx.query_row(
            "SELECT COUNT(*) FROM sources WHERE edition_id = ?1",
            [&edition_id],
            |r| r.get(0),
        )?;
        if edition_sources == 0 {
            tx.execute("DELETE FROM editions WHERE edition_id = ?1", [&edition_id])?;
            tx.execute(
                "INSERT OR REPLACE INTO deleted_entities VALUES ('edition', ?1, ?2)",
                params![edition_id, now],
            )?;
        }

        let work_sources: i64 = tx.query_row(
            "SELECT COUNT(*) FROM sources WHERE work_id = ?1",
            [&work_id],
            |r| r.get(0),
        )?;
        let work_deleted = work_sources == 0;
        if work_deleted {
            tx.execute("DELETE FROM works WHERE work_id = ?1", [&work_id])?;
            tx.execute(
                "INSERT OR REPLACE INTO deleted_entities VALUES ('work', ?1, ?2)",
                params![work_id, now],
            )?;
            if let Some(old_sid) = old_series_id {
                prune_empty_series_tx(&tx, &old_sid, &now)?;
            }
        } else {
            recompute_work_last_read_tx(&tx, &work_id, None, &now)?;
        }
        tx.commit()?;

        if work_deleted {
            self.cleanup_unused_cover(work_cover.as_deref());
        }
        self.cleanup_unused_imported_file(&url);

        Ok(ShelfDeleteOutcome {
            deleted_source_ids: vec![source_id.to_owned()],
            removed_dav_bindings,
            works: self.list_works()?,
        })
    }

    pub fn delete_work(&mut self, work_id: &str) -> Result<ShelfDeleteOutcome, CoreError> {
        let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let now = now_utc_iso();
        let work_row: Option<(Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT cover_path, series_id FROM works WHERE work_id = ?1",
                [work_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((work_cover, old_series_id)) = work_row else {
            return Err(CoreError::NotFound(format!("work '{work_id}'")));
        };

        let edition_ids: Vec<String> = {
            let mut stmt = tx.prepare("SELECT edition_id FROM editions WHERE work_id = ?1")?;
            let rows = stmt.query_map([work_id], |r| r.get::<_, String>(0))?;
            rows.collect::<Result<_, _>>()?
        };
        let source_rows: Vec<(String, String, Option<String>, Option<String>)> = {
            let mut stmt = tx.prepare(
                "SELECT source_id, url, dav_account_id, dav_href FROM sources WHERE work_id = ?1",
            )?;
            let rows = stmt.query_map([work_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            rows.collect::<Result<_, _>>()?
        };
        let alias_rows: Vec<(String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT a.account_id, a.href
                 FROM dav_source_aliases a
                 JOIN sources s ON s.source_id = a.source_id
                 WHERE s.work_id = ?1",
            )?;
            let rows = stmt.query_map([work_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<Result<_, _>>()?
        };

        let mut deleted_source_ids = Vec::with_capacity(source_rows.len());
        let mut removed_urls = Vec::with_capacity(source_rows.len());
        let mut removed_dav_bindings: Vec<(String, String)> = Vec::new();
        for (sid, url, acc, href) in source_rows {
            deleted_source_ids.push(sid);
            removed_urls.push(url);
            if let (Some(acc), Some(href)) = (acc, href) {
                let trimmed = href.trim_start_matches('/');
                if !acc.trim().is_empty() && !trimmed.is_empty() && !removed_dav_bindings.iter().any(|(a, h)| a == &acc && h == trimmed) {
                    removed_dav_bindings.push((acc, trimmed.to_owned()));
                }
            }
        }
        for (acc, href) in alias_rows {
            let trimmed = href.trim_start_matches('/').to_owned();
            if !acc.trim().is_empty() && !trimmed.is_empty() && !removed_dav_bindings.iter().any(|(a, h)| a == &acc && h == &trimmed) {
                removed_dav_bindings.push((acc, trimmed));
            }
        }

        tx.execute("DELETE FROM works WHERE work_id = ?1", [work_id])?;
        tx.execute(
            "INSERT OR REPLACE INTO deleted_entities VALUES ('work', ?1, ?2)",
            params![work_id, now],
        )?;
        for eid in &edition_ids {
            tx.execute(
                "INSERT OR REPLACE INTO deleted_entities VALUES ('edition', ?1, ?2)",
                params![eid, now],
            )?;
        }
        for sid in &deleted_source_ids {
            tx.execute(
                "INSERT OR REPLACE INTO deleted_entities VALUES ('source', ?1, ?2)",
                params![sid, now],
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO deleted_entities VALUES ('position', ?1, ?2)",
                params![sid, now],
            )?;
        }
        if let Some(old_sid) = old_series_id {
            prune_empty_series_tx(&tx, &old_sid, &now)?;
        }
        tx.commit()?;

        self.cleanup_unused_cover(work_cover.as_deref());
        for url in &removed_urls {
            self.cleanup_unused_imported_file(url);
        }

        Ok(ShelfDeleteOutcome {
            deleted_source_ids,
            removed_dav_bindings,
            works: self.list_works()?,
        })
    }

    pub fn get_work(&self, work_id: &str) -> Result<Option<WorkSummary>, CoreError> {
        Ok(self.list_works()?.into_iter().find(|w| w.work_id == work_id))
    }

    pub fn mark_work_opened(&self, work_id: &str, source_id: &str) -> Result<(), CoreError> {
        let now = now_utc_iso();
        self.conn.execute(
            "UPDATE works
             SET status = CASE WHEN status = 'unread' THEN 'reading' ELSE status END,
                 last_read_source_id = ?1,
                 last_read_at = COALESCE(last_read_at, ?2),
                 updated_at = ?2
             WHERE work_id = ?3",
            params![source_id, now, work_id],
        )?;
        Ok(())
    }

    pub fn update_local_source_file(
        &mut self,
        source_id: &str,
        new_path: &str,
        file_hash: &str,
        file_size: u64,
        detected_direction: Option<ReadingDirection>,
    ) -> Result<SourceRecord, CoreError> {
        self.update_local_source_with_dav_binding(
            source_id, new_path, file_hash, file_size, detected_direction, None, None,
        )?.ok_or_else(|| CoreError::NotFound(format!("source '{source_id}'")))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_local_source_with_dav_binding(
        &mut self,
        source_id: &str,
        new_path: &str,
        file_hash: &str,
        file_size: u64,
        detected_direction: Option<ReadingDirection>,
        binding: Option<(&str, &str)>,
        expected_source: Option<&SourceRecord>,
    ) -> Result<Option<SourceRecord>, CoreError> {
        let tx = Transaction::new_unchecked(&self.conn, rusqlite::TransactionBehavior::Immediate)?;
        if let Some(expected) = expected_source {
            if self.get_source(source_id)?.as_ref() != Some(expected) {
                return Ok(None);
            }
        }
        if let Some((account, href)) = binding {
            stage3::write_cached_dav_binding(&tx, source_id, account, href, Some(file_hash))?;
        }
        let now = now_utc_iso();
        tx.execute(
            "UPDATE sources
             SET url = ?1, file_hash = ?2, file_size = ?3,
                 detected_direction = COALESCE(?4, detected_direction), updated_at = ?5,
             content_missing = 0, metadata_placeholder = 0, dav_etag = NULL
             WHERE source_id = ?6",
            params![
                new_path,
                file_hash,
                i64::try_from(file_size).ok(),
                detected_direction.map(|d| d.as_str()),
                now,
                source_id
            ],
        )?;
        let updated = self.get_source(source_id)?;
        tx.commit()?;
        Ok(updated)
    }

    pub fn materialize_dav_source_with_enrichment(
        &mut self,
        source_id: &str,
        inspection: &crate::types::LocalFileInspection,
        binding: Option<(&str, &str)>,
        expected_source: Option<&SourceRecord>,
        enrich: bool,
    ) -> Result<Option<SourceRecord>, CoreError> {
        let initial = self.get_source(source_id)?;
        if let Some(expected) = expected_source {
            if initial.as_ref() != Some(expected) {
                return Ok(None);
            }
        }
        let Some(source_before) = initial else {
            return Err(CoreError::NotFound(format!("source '{source_id}'")));
        };
        // Perform cover file I/O BEFORE committing DB state so an I/O failure leaves
        // content_missing and metadata_placeholder untouched for a clean retry.
        // Unsupported cover MIME types (e.g. image/svg+xml) are skipped cleanly.
        // Also backfill missing covers on non-placeholder works (e.g. synced old progress
        // that had no thumbnail before this device downloaded or relinked the book).
        let needs_cover_backfill = !enrich && !self.work_has_usable_cover(&source_before.work_id)?;
        let (stored_cover, mut temp_cover) = if enrich || needs_cover_backfill {
            match inspection.cover_data_url.as_deref() {
                Some(cover) => match self.write_cover(&source_before.work_id, cover) {
                    Ok((stored, guard)) => (Some(stored), guard),
                    Err(CoreError::UnsupportedFormat { .. }) => (None, TempCover(None)),
                    Err(err) => return Err(err),
                },
                None => (None, TempCover(None)),
            }
        } else {
            (None, TempCover(None))
        };
        let tx = Transaction::new_unchecked(&self.conn, rusqlite::TransactionBehavior::Immediate)?;
        let current_source = self.get_source(source_id)?;
        if let Some(expected) = expected_source {
            if current_source.as_ref() != Some(expected) {
                return Ok(None);
            }
        }
        let Some(current_source) = current_source else {
            return Err(CoreError::NotFound(format!("source '{source_id}'")));
        };
        let now = now_utc_iso();
        if enrich {
            let effective_account = binding
                .map(|(account, _)| account)
                .or(current_source.dav_account_id.as_deref());
            let existing: Option<(String, String, bool, Option<String>, String)> = tx.query_row(
                "SELECT source_id, work_id, content_missing, dav_account_id, url FROM sources
                 WHERE file_hash=?1 AND source_id<>?2
                   AND (?3 IS NULL OR dav_account_id IS NULL OR dav_account_id=?3)
                 ORDER BY content_missing ASC, created_at ASC, source_id ASC LIMIT 1",
                params![inspection.file_hash, source_id, effective_account],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            ).optional()?;
            if let Some((existing_id, existing_work_id, existing_missing, existing_dav_account, existing_url)) = existing {
                let has_position: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM source_positions WHERE source_id=?1)", [source_id], |row| row.get(0))?;
                if !has_position {
                    let existing_path = Path::new(&existing_url);
                    let existing_needs_file = existing_missing
                        || !existing_path.is_file()
                        || crate::local::sha256_file(existing_path)
                            .map(|(hash, _)| !hash.eq_ignore_ascii_case(&inspection.file_hash))
                            .unwrap_or(true);
                    if existing_dav_account.is_none() {
                        if let Some((account, href)) = binding {
                            stage3::write_cached_dav_binding(&tx, &existing_id, account, href, Some(&inspection.file_hash))?;
                        } else if let (Some(account), Some(href)) = (
                            current_source.dav_account_id.as_deref(),
                            current_source.dav_href.as_deref(),
                        ) {
                            stage3::write_dav_binding(&tx, &existing_id, account, href)?;
                        }
                    } else if let Some((account, href)) = binding {
                        let normalized = href.trim_start_matches('/');
                        if normalized.is_empty() || !crate::webdav::safe_relative(normalized) {
                            return Err(CoreError::InvalidDavPath);
                        }
                        let still_cached: bool = tx.query_row(
                            "SELECT EXISTS(SELECT 1 FROM book_cache WHERE account_id=?1 AND href=?2 AND sha256=?3)",
                            params![account, normalized, &inspection.file_hash],
                            |row| row.get(0),
                        )?;
                        if !still_cached {
                            return Err(CoreError::PreconditionFailed);
                        }
                        tx.execute(
                            "INSERT INTO dav_source_aliases(account_id,href,source_id) VALUES(?1,?2,?3)
                             ON CONFLICT(account_id,href) DO UPDATE SET source_id=excluded.source_id",
                            params![account, normalized, existing_id],
                        )?;
                    } else if let (Some(account), Some(href)) = (
                        current_source.dav_account_id.as_deref(),
                        current_source.dav_href.as_deref(),
                    ) {
                        let normalized = href.trim_start_matches('/');
                        if !normalized.is_empty() && crate::webdav::safe_relative(normalized) {
                            tx.execute(
                                "INSERT INTO dav_source_aliases(account_id,href,source_id) VALUES(?1,?2,?3)
                                 ON CONFLICT(account_id,href) DO UPDATE SET source_id=excluded.source_id",
                                params![account, normalized, existing_id],
                            )?;
                        }
                    }
                    tx.execute(
                        "UPDATE dav_source_aliases SET source_id=?1 WHERE source_id=?2",
                        params![existing_id, source_id],
                    )?;
                    if existing_needs_file {
                        tx.execute(
                            "UPDATE sources
                             SET url = ?1, file_size = COALESCE(?2, file_size),
                                 detected_direction = COALESCE(?3, detected_direction), updated_at = ?4,
                                 content_missing = 0, metadata_placeholder = 0, dav_etag = NULL
                             WHERE source_id = ?5",
                            params![
                                inspection.file_path,
                                i64::try_from(inspection.file_size).ok(),
                                inspection.detected_direction.map(|d| d.as_str()),
                                now,
                                existing_id
                            ],
                        )?;
                    }
                    let existing_work_cover: Option<String> = tx
                        .query_row(
                            "SELECT cover_path FROM works WHERE work_id = ?1",
                            [&existing_work_id],
                            |row| row.get(0),
                        )
                        .optional()?
                        .flatten();
                    let backfill_existing_cover = stored_cover.is_some()
                        && existing_work_cover
                            .as_deref()
                            .filter(|value| !value.trim().is_empty())
                            .is_none_or(|value| !Path::new(value).is_file());
                    if backfill_existing_cover {
                        if let Some(stored) = stored_cover.as_ref() {
                            tx.execute(
                                "UPDATE works SET cover_path=?1, cover_sha256=?2, cover_mime=?3, cover_updated_at=?4 WHERE work_id=?5",
                                params![stored.path.to_string_lossy(), stored.sha256, stored.mime, now, existing_work_id],
                            )?;
                        }
                    }
                    let deleted_work_cover: Option<String> = tx
                        .query_row(
                            "SELECT cover_path FROM works WHERE work_id = ?1",
                            [&current_source.work_id],
                            |row| row.get(0),
                        )
                        .optional()?
                        .flatten();
                    tx.execute("DELETE FROM sources WHERE source_id=?1", [source_id])?;
                    tx.execute("INSERT OR REPLACE INTO deleted_entities VALUES ('source',?1,?2)", params![source_id, now])?;
                    cleanup_work_and_edition_tx(
                        &tx, &current_source.work_id, &current_source.edition_id, &existing_work_id, &now,
                    )?;
                    tx.commit()?;
                    if backfill_existing_cover {
                        temp_cover.0.take();
                        self.cleanup_unused_cover(existing_work_cover.as_deref());
                    }
                    self.cleanup_unused_cover(deleted_work_cover.as_deref());
                    return self.get_source(&existing_id);
                }
            }
        }
        let current_cover_path: Option<String> = if stored_cover.is_some() {
            tx.query_row(
                "SELECT cover_path FROM works WHERE work_id = ?1",
                [&current_source.work_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten()
        } else {
            None
        };
        let should_apply_cover = stored_cover.is_some()
            && (enrich
                || current_cover_path
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .is_none_or(|value| !Path::new(value).is_file()));
        let old_cover_path = if should_apply_cover { current_cover_path } else { None };
        if let Some((account, href)) = binding {
            let normalized = href.trim_start_matches('/');
            let reading_known_alias = current_source.dav_account_id.is_some()
                && current_source.dav_href.is_some()
                && tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM dav_source_aliases WHERE source_id=?1 AND account_id=?2 AND href=?3)",
                    params![source_id, account, normalized],
                    |row| row.get::<_, bool>(0),
                )?;
            if reading_known_alias {
                let present: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM book_cache WHERE account_id=?1 AND href=?2 AND sha256=?3)",
                    params![account, normalized, &inspection.file_hash],
                    |row| row.get(0),
                )?;
                if !present {
                    return Err(CoreError::PreconditionFailed);
                }
            } else {
                stage3::write_cached_dav_binding(&tx, source_id, account, href, Some(&inspection.file_hash))?;
            }
        }
        tx.execute(
            "UPDATE sources
             SET url = ?1, file_hash = ?2, file_size = ?3,
                 detected_direction = COALESCE(?4, detected_direction), updated_at = ?5,
             content_missing = 0, metadata_placeholder = 0, dav_etag = NULL
             WHERE source_id = ?6",
            params![
                inspection.file_path,
                inspection.file_hash,
                i64::try_from(inspection.file_size).ok(),
                inspection.detected_direction.map(|d| d.as_str()),
                now,
                source_id
            ],
        )?;
        if enrich {
            let title = inspection.title.as_deref().filter(|value| !value.trim().is_empty()).unwrap_or(&current_source.title);
            let author = inspection.author.as_deref().filter(|value| !value.trim().is_empty()).unwrap_or(&current_source.author);
            let fallback_identity = format!(
                "{}:sha256:{}",
                inspection.provider_id,
                &inspection.file_hash[..inspection.file_hash.len().min(24)]
            );
            let identity_key = inspection
                .identity_key
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(&fallback_identity);
            tx.execute(
                "UPDATE sources SET identity_key=?1,title=?2,author=?3,language=COALESCE(?4,language),
                 updated_at=?5 WHERE source_id=?6",
                params![identity_key, title, author, inspection.language, now, source_id],
            )?;
            tx.execute(
                "UPDATE works SET title=CASE WHEN trim(title)='' OR title=?1 THEN ?2 ELSE title END,
                 author=CASE WHEN trim(author)='' THEN ?3 ELSE author END, updated_at=?4 WHERE work_id=?5",
                params![current_source.title, title, author, now, current_source.work_id],
            )?;
            if let Some(name) = inspection
                .series_name
                .as_deref()
                .map(trim_key)
                .filter(|value| !value.is_empty())
            {
                let has_series: bool = tx.query_row(
                    "SELECT (series_id IS NOT NULL) OR (series_name IS NOT NULL AND trim(series_name) <> '')
                     FROM works WHERE work_id = ?1",
                    [&current_source.work_id],
                    |row| row.get(0),
                )?;
                if !has_series {
                    set_work_series_tx(&tx, &current_source.work_id, name, &now)?;
                }
            }
            if let Some(volume) = inspection.volume_number.as_deref().filter(|value| !value.trim().is_empty()) {
                tx.execute("UPDATE works SET volume_number=?1 WHERE work_id=?2 AND (volume_number IS NULL OR trim(volume_number)='')", params![volume, current_source.work_id])?;
            }
        }
        if should_apply_cover {
            if let Some(stored) = stored_cover.as_ref() {
                tx.execute(
                    "UPDATE works SET cover_path=?1, cover_sha256=?2, cover_mime=?3, cover_updated_at=?4 WHERE work_id=?5",
                    params![stored.path.to_string_lossy(), stored.sha256, stored.mime, now, current_source.work_id],
                )?;
            }
        }
        let updated = self.get_source(source_id)?;
        tx.commit()?;
        if should_apply_cover {
            temp_cover.0.take();
            self.cleanup_unused_cover(old_cover_path.as_deref());
        }
        Ok(updated)
    }

    pub fn save_local_position(
        &mut self,
        source_id: &str,
        position: SourcePosition,
        direction_pref: Option<ReadingDirection>,
    ) -> Result<Vec<WorkSummary>, CoreError> {
        self.save_local_position_with_prefs(source_id, position, direction_pref, None)
    }

    pub fn save_local_position_with_prefs(
        &mut self,
        source_id: &str,
        position: SourcePosition,
        direction_pref: Option<ReadingDirection>,
        page_turn_direction: Option<PageTurnDirection>,
    ) -> Result<Vec<WorkSummary>, CoreError> {
        let tx = self.conn.transaction()?;
        let now = now_utc_iso();
        let work_id: String = tx
            .query_row(
                "SELECT work_id FROM sources WHERE source_id = ?1",
                params![source_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| CoreError::NotFound(format!("source '{source_id}'")))?;

        if let Some(dir) = direction_pref {
            tx.execute(
                "UPDATE sources SET direction_pref = ?1, updated_at = ?2 WHERE source_id = ?3",
                params![dir.as_str(), now, source_id],
            )?;
        }
        if let Some(turn_dir) = page_turn_direction {
            tx.execute(
                "UPDATE sources SET page_turn_direction = ?1, updated_at = ?2 WHERE source_id = ?3",
                params![turn_dir.as_str(), now, source_id],
            )?;
        }

        let cur_status = get_work_status_tx(&tx, &work_id)?;
        let next_status = cur_status.max(WorkStatus::Reading);
        tx.execute(
            "UPDATE works SET status = ?1, updated_at = ?2 WHERE work_id = ?3",
            params![next_status.as_str(), now, work_id],
        )?;

        upsert_position_tx(&tx, source_id, &work_id, &position, &now)?;
        tx.commit()?;
        self.list_works()
    }

    pub fn find_local_candidates(
        &self,
        provider_id: &str,
        file_hash: Option<&str>,
        identity_key: Option<&str>,
        title: Option<&str>,
        author: Option<&str>,
        edition_label: Option<&str>,
    ) -> Result<Vec<CandidateMatch>, CoreError> {
        let mut out = Vec::new();
        let mut seen_sources = std::collections::HashSet::new();
        let mut seen_work_title = std::collections::HashSet::new();

        let works = self.list_works()?;

        if let Some(hash) = file_hash.filter(|h| !h.trim().is_empty()) {
            for work in &works {
                for ed in &work.editions {
                    for src in &ed.sources {
                        if src.file_hash.as_deref() == Some(hash) && src.provider_id == provider_id {
                            seen_sources.insert(src.source_id.clone());
                            out.push(CandidateMatch {
                                kind: CandidateMatchKind::ExactSourceHash,
                                work_id: work.work_id.clone(),
                                work_title: work.title.clone(),
                                work_author: work.author.clone(),
                                edition_id: Some(ed.edition_id.clone()),
                                edition_label: Some(ed.label.clone()),
                                source_id: Some(src.source_id.clone()),
                                source_provider_id: Some(src.provider_id.clone()),
                                source_url: Some(src.url.clone()),
                                content_changed: false,
                                reason: "檔案 SHA-256 完全相同（可能僅改名或移動位置）".to_string(),
                            });
                        }
                    }
                }
            }
        }

        if let Some(ikey) = identity_key.filter(|k| !k.trim().is_empty()) {
            for work in &works {
                for ed in &work.editions {
                    for src in &ed.sources {
                        if src.identity_key == ikey && !seen_sources.contains(&src.source_id) {
                            seen_sources.insert(src.source_id.clone());
                            let content_changed = match (src.file_hash.as_deref(), file_hash) {
                                (Some(old), Some(new)) => old != new,
                                _ => false,
                            };
                            let reason = if content_changed {
                                "識別鍵相符但檔案內容雜湊已變更（同來源更新或改版）".to_string()
                            } else {
                                format!("識別鍵相符（{ikey}）")
                            };
                            out.push(CandidateMatch {
                                kind: CandidateMatchKind::ExactIdentityKey,
                                work_id: work.work_id.clone(),
                                work_title: work.title.clone(),
                                work_author: work.author.clone(),
                                edition_id: Some(ed.edition_id.clone()),
                                edition_label: Some(ed.label.clone()),
                                source_id: Some(src.source_id.clone()),
                                source_provider_id: Some(src.provider_id.clone()),
                                source_url: Some(src.url.clone()),
                                content_changed,
                                reason,
                            });
                        }
                    }
                }
            }
        }

        let norm_title = title.map(normalize_match_text).unwrap_or_default();
        let norm_author = author.map(normalize_match_text).unwrap_or_default();
        let norm_edition = edition_label.map(normalize_match_text).unwrap_or_default();

        if !norm_title.is_empty() {
            for work in &works {
                if seen_work_title.contains(&work.work_id) {
                    continue;
                }
                let work_norm_title = normalize_match_text(&work.title);
                let work_norm_author = normalize_match_text(&work.author);
                let title_matches = work_norm_title == norm_title
                    || work
                        .editions
                        .iter()
                        .flat_map(|e| e.sources.iter())
                        .any(|s| normalize_match_text(&s.title) == norm_title);

                if !title_matches {
                    continue;
                }

                let same_author = !norm_author.is_empty()
                    && !work_norm_author.is_empty()
                    && norm_author == work_norm_author;

                let matching_ed = work.editions.iter().find(|e| {
                    !norm_edition.is_empty() && normalize_match_text(&e.label) == norm_edition
                });
                let sample_src = matching_ed
                    .and_then(|e| e.sources.first())
                    .or_else(|| work.editions.first().and_then(|e| e.sources.first()));

                if sample_src.is_some_and(|s| seen_sources.contains(&s.source_id))
                    && work.editions.len() == 1
                {
                    continue;
                }

                seen_work_title.insert(work.work_id.clone());
                let reason = if same_author {
                    "書名與作者相符，請確認是否為同版來源、另一版本或同名異作".to_string()
                } else {
                    "書名相符（作者缺值或不同），請確認是否連結或獨立成書".to_string()
                };
                out.push(CandidateMatch {
                    kind: CandidateMatchKind::SameTitleAuthor,
                    work_id: work.work_id.clone(),
                    work_title: work.title.clone(),
                    work_author: work.author.clone(),
                    edition_id: matching_ed.map(|e| e.edition_id.clone()),
                    edition_label: matching_ed.map(|e| e.label.clone()),
                    source_id: sample_src.map(|s| s.source_id.clone()),
                    source_provider_id: sample_src.map(|s| s.provider_id.clone()),
                    source_url: sample_src.map(|s| s.url.clone()),
                    content_changed: false,
                    reason,
                });
            }
        }

        Ok(out)
    }
}

fn ensure_stage2_columns(conn: &Connection) -> Result<(), CoreError> {
    ensure_column(conn, "sources", "file_hash", "TEXT")?;
    ensure_column(conn, "sources", "file_size", "INTEGER")?;
    ensure_column(conn, "sources", "edition_label", "TEXT")?;
    ensure_column(conn, "sources", "detected_direction", "TEXT")?;
    ensure_column(conn, "source_positions", "epub_cfi", "TEXT")?;
    ensure_column(conn, "source_positions", "page_number", "INTEGER")?;
    ensure_column(conn, "source_positions", "page_ratio", "REAL")?;
    ensure_column(conn, "source_positions", "content_hash", "TEXT")?;
    conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_sources_file_hash ON sources(file_hash);")?;
    Ok(())
}

fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool, CoreError> {
    let pragma = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&pragma)?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(cols.iter().any(|c| c == column))
}

fn ensure_column(conn: &Connection, table: &str, column: &str, col_type: &str) -> Result<(), CoreError> {
    if !has_column(conn, table, column)? {
        let alter = format!("ALTER TABLE {table} ADD COLUMN {column} {col_type}");
        conn.execute(&alter, [])?;
    }
    Ok(())
}

fn next_monotonic_iso(prev: Option<&str>) -> String {
    let now = Utc::now();
    if let Some(prev_str) = prev {
        if let Ok(prev_dt) = chrono::DateTime::parse_from_rfc3339(prev_str) {
            let prev_utc = prev_dt.with_timezone(&Utc);
            if now <= prev_utc {
                return (prev_utc + chrono::Duration::milliseconds(1))
                    .to_rfc3339_opts(SecondsFormat::Millis, true);
            }
        }
    }
    now.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn migrate_legacy_page_turn_direction(conn: &Connection) -> Result<(), CoreError> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM app_settings WHERE key = 'reader'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let Some(raw) = raw else {
        return Ok(());
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Ok(());
    };
    let Some(legacy_str) = val.get("pageTurnDirection").and_then(serde_json::Value::as_str) else {
        return Ok(());
    };
    let Ok(legacy_dir) = PageTurnDirection::from_str(legacy_str) else {
        return Ok(());
    };
    if !legacy_dir.is_auto() {
        let now = now_utc_iso();
        conn.execute(
            "UPDATE sources SET page_turn_direction = ?1 WHERE page_turn_direction = 'auto'",
            params![legacy_dir.as_str()],
        )?;
        conn.execute(
            "INSERT INTO app_settings (key, value, updated_at) VALUES ('legacy_page_turn_direction', ?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![legacy_dir.as_str(), now],
        )?;
    }
    Ok(())
}

pub(crate) fn save_reader_settings_with_timestamp_tx(
    tx: &Transaction<'_>,
    mut settings: ReaderSettings,
    updated_at: &str,
) -> Result<(), CoreError> {
    settings.clamp();
    let value = serde_json::to_string(&settings)?;
    tx.execute(
        "INSERT INTO app_settings (key, value, updated_at) VALUES ('reader', ?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        params![value, updated_at],
    )?;
    Ok(())
}

fn normalize_match_text(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '《' | '》' | '「' | '」' | '『' | '』' | '【' | '】' | '〈' | '〉' | '·' | '・'
                )
        })
        .flat_map(|c| c.to_lowercase())
        .collect()
}

pub(crate) fn upsert_position_tx(
    tx: &Transaction<'_>,
    source_id: &str,
    work_id: &str,
    pos: &SourcePosition,
    now: &str,
) -> Result<(), CoreError> {
    let pos_ts = if pos.updated_at.trim().is_empty() {
        now.to_string()
    } else {
        pos.updated_at.clone()
    };
    tx.execute(
        "INSERT INTO source_positions (
            source_id, chapter_id, chapter_title, url, paragraph_index, char_offset,
            first_line_snippet, kindle_location, epub_cfi, page_number, page_ratio,
            content_hash, precision, direction, spread_mode, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
        ON CONFLICT(source_id) DO UPDATE SET
            chapter_id = excluded.chapter_id,
            chapter_title = excluded.chapter_title,
            url = excluded.url,
            paragraph_index = excluded.paragraph_index,
            char_offset = excluded.char_offset,
            first_line_snippet = excluded.first_line_snippet,
            kindle_location = excluded.kindle_location,
            epub_cfi = excluded.epub_cfi,
            page_number = excluded.page_number,
            page_ratio = excluded.page_ratio,
            content_hash = excluded.content_hash,
            precision = excluded.precision,
            direction = excluded.direction,
            spread_mode = excluded.spread_mode,
            updated_at = excluded.updated_at",
        params![
            source_id,
            pos.chapter_id,
            pos.chapter_title,
            pos.url,
            pos.paragraph_index,
            pos.char_offset,
            pos.first_line_snippet,
            pos.kindle_location,
            pos.epub_cfi,
            pos.page_number,
            pos.page_ratio,
            pos.content_hash,
            pos.precision.as_str(),
            pos.direction.as_str(),
            pos.spread_mode.as_str(),
            pos_ts,
        ],
    )?;

    tx.execute(
        "UPDATE works SET last_read_source_id = ?1, last_read_at = ?2, updated_at = ?3 WHERE work_id = ?4",
        params![source_id, pos_ts, now, work_id],
    )?;
    Ok(())
}

struct ExistingSourceRow {
    source_id: String,
    edition_id: String,
    work_id: String,
    title: String,
    author: String,
    url: String,
    language: Option<String>,
    file_hash: Option<String>,
    file_size: Option<u64>,
    edition_label: Option<String>,
    detected_direction: Option<ReadingDirection>,
    direction_pref: ReadingDirection,
    page_turn_direction: PageTurnDirection,
}

fn find_existing_source(
    tx: &Transaction<'_>,
    input: &UpsertSourceInput,
) -> Result<Option<ExistingSourceRow>, CoreError> {
    if let Some(sid) = input.source_id.as_deref().filter(|s| !s.trim().is_empty()) {
        if let Some(found) = query_source_by_clause(tx, "source_id = ?1", sid)? {
            return Ok(Some(found));
        }
    }
    if !input.identity_key.trim().is_empty() && !input.provider_id.starts_with("local-") {
        if let Some(found) = query_source_by_provider_and_key(tx, &input.provider_id, &input.identity_key)? {
            return Ok(Some(found));
        }
    }
    if let Some(hash) = input.file_hash.as_deref().filter(|h| !h.trim().is_empty()) {
        if let Some(found) = query_source_by_clause(tx, "file_hash = ?1", hash)? {
            if found.edition_id != "" {
                return Ok(Some(found));
            }
        }
    }
    Ok(None)
}

fn query_source_by_clause(
    tx: &Transaction<'_>,
    where_clause: &str,
    param: &str,
) -> Result<Option<ExistingSourceRow>, CoreError> {
    let sql = format!(
        "SELECT source_id, edition_id, work_id, title, author, url, language,
                file_hash, file_size, edition_label, detected_direction, direction_pref,
                page_turn_direction
         FROM sources WHERE {where_clause} LIMIT 1"
    );
    let row = tx
        .query_row(&sql, params![param], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<i64>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, String>(11)?,
                row.get::<_, String>(12)?,
            ))
        })
        .optional()?;

    match row {
        Some((
            source_id,
            edition_id,
            work_id,
            title,
            author,
            url,
            language,
            file_hash,
            file_size,
            edition_label,
            detected_dir_str,
            dir_str,
            page_turn_str,
        )) => Ok(Some(ExistingSourceRow {
            source_id,
            edition_id,
            work_id,
            title,
            author,
            url,
            language,
            file_hash,
            file_size: file_size.and_then(|v| u64::try_from(v).ok()),
            edition_label,
            detected_direction: detected_dir_str
                .as_deref()
                .map(ReadingDirection::from_str)
                .transpose()?,
            direction_pref: ReadingDirection::from_str(&dir_str)?,
            page_turn_direction: PageTurnDirection::from_str(&page_turn_str).unwrap_or_default(),
        })),
        None => Ok(None),
    }
}

fn query_source_by_provider_and_key(
    tx: &Transaction<'_>,
    provider_id: &str,
    identity_key: &str,
) -> Result<Option<ExistingSourceRow>, CoreError> {
    let row = tx
        .query_row(
            "SELECT source_id, edition_id, work_id, title, author, url, language,
                    file_hash, file_size, edition_label, detected_direction, direction_pref,
                    page_turn_direction
             FROM sources
             WHERE provider_id = ?1 AND identity_key = ?2
             ORDER BY created_at ASC
             LIMIT 1",
            params![provider_id, identity_key],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<i64>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, Option<String>>(10)?,
                    row.get::<_, String>(11)?,
                    row.get::<_, String>(12)?,
                ))
            },
        )
        .optional()?;

    match row {
        Some((
            source_id,
            edition_id,
            work_id,
            title,
            author,
            url,
            language,
            file_hash,
            file_size,
            edition_label,
            detected_dir_str,
            dir_str,
            page_turn_str,
        )) => Ok(Some(ExistingSourceRow {
            source_id,
            edition_id,
            work_id,
            title,
            author,
            url,
            language,
            file_hash,
            file_size: file_size.and_then(|v| u64::try_from(v).ok()),
            edition_label,
            detected_direction: detected_dir_str
                .as_deref()
                .map(ReadingDirection::from_str)
                .transpose()?,
            direction_pref: ReadingDirection::from_str(&dir_str)?,
            page_turn_direction: PageTurnDirection::from_str(&page_turn_str).unwrap_or_default(),
        })),
        None => Ok(None),
    }
}

fn get_work_status_tx(tx: &Transaction<'_>, work_id: &str) -> Result<WorkStatus, CoreError> {
    let status_str: Option<String> = tx
        .query_row(
            "SELECT status FROM works WHERE work_id = ?1",
            params![work_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(s) = status_str else {
        return Err(CoreError::NotFound(format!("work '{work_id}'")));
    };
    WorkStatus::from_str(&s)
}

fn resolve_or_create_edition_tx(
    tx: &Transaction<'_>,
    work_id: &str,
    relation: SourceRelation,
    language: Option<&str>,
    edition_label: Option<&str>,
    provider_id: &str,
    now: &str,
) -> Result<String, CoreError> {
    if relation == SourceRelation::SameEdition {
        if let Some(lbl) = edition_label.filter(|s| !s.trim().is_empty()) {
            let matching_ed: Option<String> = tx
                .query_row(
                    "SELECT edition_id FROM editions WHERE work_id = ?1 AND label = ?2 ORDER BY sort_order ASC, created_at ASC LIMIT 1",
                    params![work_id, lbl],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(ed_id) = matching_ed {
                return Ok(ed_id);
            }
        }
        if let Some(lang) = language {
            let matching_ed: Option<String> = tx
                .query_row(
                    "SELECT edition_id FROM editions WHERE work_id = ?1 AND language = ?2 ORDER BY sort_order ASC, created_at ASC LIMIT 1",
                    params![work_id, lang],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(ed_id) = matching_ed {
                return Ok(ed_id);
            }
        }

        let first_ed: Option<String> = tx
            .query_row(
                "SELECT edition_id FROM editions WHERE work_id = ?1 ORDER BY sort_order ASC, created_at ASC LIMIT 1",
                params![work_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(ed_id) = first_ed {
            return Ok(ed_id);
        }
    }

    let next_order: i64 = tx.query_row(
        "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM editions WHERE work_id = ?1",
        params![work_id],
        |row| row.get(0),
    )?;

    let edition_id = Uuid::new_v4().to_string();
    let label = edition_label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| match relation {
            SourceRelation::Translation => language
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("譯本 ({provider_id})")),
            _ => language
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| "原版".to_string()),
        });

    tx.execute(
        "INSERT INTO editions (edition_id, work_id, label, language, sort_order, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![edition_id, work_id, label, language, next_order, now],
    )?;
    Ok(edition_id)
}

pub(crate) fn trim_key(raw: &str) -> &str {
    // Match ECMAScript String.prototype.trim(): includes U+FEFF, excludes U+0085.
    raw.trim_matches(|ch: char| ch == '\u{FEFF}' || (ch != '\u{0085}' && ch.is_whitespace()))
}

pub(crate) fn normalize_shelf_tags(raw_tags: &[String]) -> Vec<String> {
    let mut seen = HashSet::<String>::new();
    let mut out = Vec::new();
    for raw in raw_tags {
        for part in raw.split(|ch: char| {
            ch.is_whitespace() || ch == '\u{FEFF}' || matches!(ch, ',' | '，' | '、')
        }) {
            if !part.is_empty() && seen.insert(part.to_string()) {
                out.push(part.to_string());
            }
        }
    }
    out
}

fn sha256_hex_prefix(namespace: &str, value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(namespace.as_bytes());
    hasher.update(value.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(24);
    for byte in &digest[..12] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

pub(crate) fn deterministic_series_id(name: &str) -> String {
    format!("series-{}", sha256_hex_prefix("shuyu-series-v1:", trim_key(name)))
}

pub(crate) fn deterministic_tag_id(name: &str) -> String {
    format!("tag-{}", sha256_hex_prefix("shuyu-tag-v1:", trim_key(name)))
}

pub(crate) fn tag_link_key(series_id: Option<&str>, work_id: Option<&str>, tag_id: &str) -> String {
    match (series_id, work_id) {
        (Some(sid), None) => format!("s:{sid}:{tag_id}"),
        (None, Some(wid)) => format!("w:{wid}:{tag_id}"),
        _ => unreachable!("shelf tag link must target either series_id or work_id"),
    }
}

pub(crate) fn resolve_or_create_series_tx(
    tx: &Transaction<'_>,
    raw_name: &str,
    now: &str,
) -> Result<Option<(String, String)>, CoreError> {
    let name = trim_key(raw_name);
    if name.is_empty() {
        return Ok(None);
    }
    if let Some(existing) = tx
        .query_row(
            "SELECT series_id FROM series WHERE name = ?1 ORDER BY updated_at DESC, series_id ASC LIMIT 1",
            [name],
            |row| row.get::<_, String>(0),
        )
        .optional()?
    {
        return Ok(Some((existing, name.to_string())));
    }
    let candidate = deterministic_series_id(name);
    let collision: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM series WHERE series_id = ?1)
             OR EXISTS(SELECT 1 FROM series_tombstones WHERE series_id = ?1)",
        [&candidate],
        |row| row.get(0),
    )?;
    let series_id = if collision {
        format!("series-{}", Uuid::new_v4().simple())
    } else {
        candidate
    };
    tx.execute(
        "INSERT INTO series(series_id, name, updated_at) VALUES (?1, ?2, ?3)",
        params![series_id, name, now],
    )?;
    tx.execute("DELETE FROM series_tombstones WHERE series_id = ?1", [&series_id])?;
    Ok(Some((series_id, name.to_string())))
}

pub(crate) fn ensure_tag_tx(
    tx: &Transaction<'_>,
    name: &str,
    now: &str,
) -> Result<String, CoreError> {
    if let Some(existing) = tx
        .query_row("SELECT tag_id FROM tags WHERE name = ?1", [name], |row| {
            row.get::<_, String>(0)
        })
        .optional()?
    {
        return Ok(existing);
    }
    let candidate = deterministic_tag_id(name);
    let taken: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM tags WHERE tag_id = ?1)",
        [&candidate],
        |row| row.get(0),
    )?;
    let tag_id = if taken {
        format!("tag-{}", Uuid::new_v4().simple())
    } else {
        candidate
    };
    tx.execute(
        "INSERT INTO tags(tag_id, name, updated_at) VALUES (?1, ?2, ?3)",
        params![tag_id, name, now],
    )?;
    Ok(tag_id)
}

pub(crate) fn link_unlinked_work_series_tx(
    tx: &Transaction<'_>,
    now: &str,
) -> Result<(), CoreError> {
    let mut stmt = tx.prepare(
        "SELECT work_id, series_name FROM works WHERE series_id IS NULL AND series_name IS NOT NULL",
    )?;
    let rows: Vec<(String, String)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    drop(stmt);
    for (work_id, raw_name) in rows {
        if let Some((series_id, norm_name)) = resolve_or_create_series_tx(tx, &raw_name, now)? {
            tx.execute(
                "UPDATE works
                 SET series_id = ?1, series_name = ?2, series_updated_at = COALESCE(series_updated_at, updated_at)
                 WHERE work_id = ?3",
                params![series_id, norm_name, work_id],
            )?;
        } else {
            tx.execute("UPDATE works SET series_name = NULL WHERE work_id = ?1", [work_id])?;
        }
    }
    Ok(())
}

pub(crate) fn prune_empty_series_tx(
    tx: &Transaction<'_>,
    series_id: &str,
    now: &str,
) -> Result<(), CoreError> {
    let count: i64 = tx.query_row(
        "SELECT COUNT(*) FROM works WHERE series_id = ?1",
        [series_id],
        |row| row.get(0),
    )?;
    if count == 0 {
        let removed = tx.execute("DELETE FROM series WHERE series_id = ?1", [series_id])?;
        if removed > 0 {
            tx.execute(
                "INSERT OR REPLACE INTO series_tombstones(series_id, updated_at) VALUES (?1, ?2)",
                params![series_id, now],
            )?;
        }
    }
    Ok(())
}

pub(crate) fn set_work_series_tx(
    tx: &Transaction<'_>,
    work_id: &str,
    raw_series_name: &str,
    now: &str,
) -> Result<(), CoreError> {
    let new_name = trim_key(raw_series_name);
    let old_series_id: Option<String> = tx
        .query_row(
            "SELECT series_id FROM works WHERE work_id = ?1",
            [work_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();

    if new_name.is_empty() {
        tx.execute(
            "UPDATE works SET series_id = NULL, series_name = NULL, series_updated_at = ?1 WHERE work_id = ?2",
            params![now, work_id],
        )?;
        if let Some(old_sid) = old_series_id {
            prune_empty_series_tx(tx, &old_sid, now)?;
        }
        return Ok(());
    }

    let existing_target: Option<String> = tx
        .query_row(
            "SELECT series_id FROM series WHERE name = ?1 ORDER BY updated_at DESC, series_id ASC LIMIT 1",
            [new_name],
            |row| row.get(0),
        )
        .optional()?;

    if let Some(target_sid) = existing_target {
        if old_series_id.as_deref() == Some(target_sid.as_str()) {
            tx.execute(
                "UPDATE works SET series_name = ?1 WHERE work_id = ?2",
                params![new_name, work_id],
            )?;
            return Ok(());
        }
        tx.execute(
            "UPDATE works SET series_id = ?1, series_name = ?2, series_updated_at = ?3 WHERE work_id = ?4",
            params![target_sid, new_name, now, work_id],
        )?;
        if let Some(old_sid) = old_series_id {
            prune_empty_series_tx(tx, &old_sid, now)?;
        }
        return Ok(());
    }

    // New series name does not exist yet. If this work is the sole member of its current series,
    // rename the series in place so all series-level tags follow automatically.
    if let Some(ref old_sid) = old_series_id {
        let member_count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM works WHERE series_id = ?1",
            [old_sid],
            |row| row.get(0),
        )?;
        if member_count == 1 {
            tx.execute(
                "UPDATE series SET name = ?1, updated_at = ?2 WHERE series_id = ?3",
                params![new_name, now, old_sid],
            )?;
            tx.execute(
                "UPDATE works SET series_name = ?1, series_updated_at = ?2 WHERE work_id = ?3",
                params![new_name, now, work_id],
            )?;
            return Ok(());
        }
    }

    let (new_sid, norm_name) = resolve_or_create_series_tx(tx, new_name, now)?
        .expect("non-empty series name resolves to a series row");
    tx.execute(
        "UPDATE works SET series_id = ?1, series_name = ?2, series_updated_at = ?3 WHERE work_id = ?4",
        params![new_sid, norm_name, now, work_id],
    )?;
    if let Some(old_sid) = old_series_id {
        prune_empty_series_tx(tx, &old_sid, now)?;
    }
    Ok(())
}

pub(crate) fn merge_work_tags_tx(
    tx: &Transaction<'_>,
    from: &str,
    to: &str,
    now: &str,
) -> Result<(), CoreError> {
    if from == to {
        return Ok(());
    }
    let mut stmt = tx.prepare(
        "SELECT tag_id FROM shelf_tag_links WHERE work_id = ?1 AND deleted = 0 ORDER BY rowid",
    )?;
    let tag_ids: Vec<String> = stmt
        .query_map([from], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    drop(stmt);
    for tag_id in tag_ids {
        let link_key = tag_link_key(None, Some(to), &tag_id);
        tx.execute(
            "INSERT INTO shelf_tag_links(link_key, series_id, work_id, tag_id, updated_at, deleted)
             VALUES (?1, NULL, ?2, ?3, ?4, 0)
             ON CONFLICT(link_key) DO UPDATE SET
                 updated_at = CASE WHEN deleted = 1 THEN excluded.updated_at ELSE updated_at END,
                 deleted = 0",
            params![link_key, to, tag_id, now],
        )?;
    }
    Ok(())
}

pub(crate) fn merge_series_tags_tx(
    tx: &Transaction<'_>,
    from: &str,
    to: &str,
    now: &str,
) -> Result<(), CoreError> {
    if from == to {
        return Ok(());
    }
    let mut stmt = tx.prepare(
        "SELECT tag_id FROM shelf_tag_links WHERE series_id = ?1 AND deleted = 0 ORDER BY rowid",
    )?;
    let tag_ids: Vec<String> = stmt
        .query_map([from], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    drop(stmt);
    for tag_id in tag_ids {
        let link_key = tag_link_key(Some(to), None, &tag_id);
        tx.execute(
            "INSERT INTO shelf_tag_links(link_key, series_id, work_id, tag_id, updated_at, deleted)
             VALUES (?1, ?2, NULL, ?3, ?4, 0)
             ON CONFLICT(link_key) DO UPDATE SET
                 updated_at = CASE WHEN deleted = 1 THEN excluded.updated_at ELSE updated_at END,
                 deleted = 0",
            params![link_key, to, tag_id, now],
        )?;
    }
    Ok(())
}

fn has_table(conn: &Connection, table: &str) -> Result<bool, CoreError> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [table],
        |row| row.get(0),
    )?)
}

fn migrate_series_and_shelf_tags(conn: &mut Connection) -> Result<(), CoreError> {
    conn.execute("CREATE INDEX IF NOT EXISTS idx_works_series_id ON works(series_id)", [])?;
    let now = now_utc_iso();
    let tx = conn.transaction()?;
    link_unlinked_work_series_tx(&tx, &now)?;
    if has_table(&tx, "work_tags")? {
        let mut stmt = tx.prepare("SELECT work_id, tag FROM work_tags ORDER BY rowid")?;
        let rows: Vec<(String, String)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        drop(stmt);
        for (work_id, raw_tag) in rows {
            for tag in normalize_shelf_tags(&[raw_tag]) {
                let tag_id = ensure_tag_tx(&tx, &tag, &now)?;
                let key = tag_link_key(None, Some(&work_id), &tag_id);
                tx.execute(
                    "INSERT OR IGNORE INTO shelf_tag_links(link_key, series_id, work_id, tag_id, updated_at, deleted)
                     VALUES (?1, NULL, ?2, ?3, ?4, 0)",
                    params![key, work_id, tag_id, now],
                )?;
            }
        }
        tx.execute("DROP TABLE work_tags", [])?;
    }
    if has_table(&tx, "series_tags")? {
        let mut stmt = tx.prepare("SELECT series_name, tag FROM series_tags ORDER BY rowid")?;
        let rows: Vec<(String, String)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        drop(stmt);
        for (series_name, raw_tag) in rows {
            let Some((series_id, _)) = resolve_or_create_series_tx(&tx, &series_name, &now)? else {
                continue;
            };
            for tag in normalize_shelf_tags(&[raw_tag]) {
                let tag_id = ensure_tag_tx(&tx, &tag, &now)?;
                let key = tag_link_key(Some(&series_id), None, &tag_id);
                tx.execute(
                    "INSERT OR IGNORE INTO shelf_tag_links(link_key, series_id, work_id, tag_id, updated_at, deleted)
                     VALUES (?1, ?2, NULL, ?3, ?4, 0)",
                    params![key, series_id, tag_id, now],
                )?;
            }
        }
        tx.execute("DROP TABLE series_tags", [])?;
    }
    tx.commit()?;
    Ok(())
}

fn cleanup_work_and_edition_tx(
    tx: &Transaction<'_>,
    work_id: &str,
    edition_id: &str,
    destination_work_id: &str,
    now: &str,
) -> Result<(), CoreError> {
    let edition_sources: i64 = tx.query_row(
        "SELECT COUNT(*) FROM sources WHERE edition_id = ?1",
        params![edition_id],
        |row| row.get(0),
    )?;
    if edition_sources == 0 {
        tx.execute(
            "DELETE FROM editions WHERE edition_id = ?1",
            params![edition_id],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO deleted_entities VALUES ('edition', ?1, ?2)",
            params![edition_id, now],
        )?;
    }

    let work_sources: i64 = tx.query_row(
        "SELECT COUNT(*) FROM sources WHERE work_id = ?1",
        params![work_id],
        |row| row.get(0),
    )?;
    if work_sources == 0 {
        let old_series_id: Option<String> = tx
            .query_row(
                "SELECT series_id FROM works WHERE work_id = ?1",
                params![work_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        merge_work_tags_tx(tx, work_id, destination_work_id, now)?;
        tx.execute("DELETE FROM works WHERE work_id = ?1", params![work_id])?;
        tx.execute(
            "INSERT OR REPLACE INTO deleted_entities VALUES ('work', ?1, ?2)",
            params![work_id, now],
        )?;
        if let Some(old_sid) = old_series_id {
            prune_empty_series_tx(tx, &old_sid, now)?;
        }
    } else {
        recompute_work_last_read_tx(tx, work_id, None, now)?;
    }
    Ok(())
}

fn recompute_work_last_read_tx(
    tx: &Transaction<'_>,
    work_id: &str,
    fallback_source_id: Option<&str>,
    now: &str,
) -> Result<(), CoreError> {
    let latest_pos: Option<(String, String)> = tx
        .query_row(
            "SELECT s.source_id, sp.updated_at
             FROM sources s
             JOIN source_positions sp ON sp.source_id = s.source_id
             WHERE s.work_id = ?1
             ORDER BY sp.updated_at DESC, s.created_at DESC
             LIMIT 1",
            params![work_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;

    if let Some((sid, updated_at)) = latest_pos {
        tx.execute(
            "UPDATE works SET last_read_source_id = ?1, last_read_at = ?2, updated_at = ?3 WHERE work_id = ?4",
            params![sid, updated_at, now, work_id],
        )?;
        return Ok(());
    }

    let any_source: Option<(String, String)> = tx
        .query_row(
            "SELECT source_id, updated_at FROM sources WHERE work_id = ?1 ORDER BY updated_at DESC LIMIT 1",
            params![work_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;

    let (last_sid, last_at) = match (fallback_source_id, any_source) {
        (Some(sid), _) => (Some(sid.to_string()), Some(now.to_string())),
        (None, Some((sid, ts))) => (Some(sid), Some(ts)),
        (None, None) => (None, None),
    };

    tx.execute(
        "UPDATE works SET last_read_source_id = ?1, last_read_at = ?2, updated_at = ?3 WHERE work_id = ?4",
        params![last_sid, last_at, now, work_id],
    )?;
    Ok(())
}
