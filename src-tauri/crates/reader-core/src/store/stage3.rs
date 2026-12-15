use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use super::{ensure_column, now_utc_iso, ReaderStore, TempCover};
use crate::types::{DavAccountInput, DavAccountPublic, DavAccountPurpose, DavPreset};
use crate::webdav::{base_url, collection_url, safe_relative, WebDavConfig};
use crate::CoreError;

fn table_has_column(conn: &Connection, table: &str, column: &str) -> Result<bool, CoreError> {
    let pragma = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&pragma)?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(cols.iter().any(|c| c == column))
}

fn migrate_legacy_shared_accounts(tx: &Transaction<'_>) -> Result<(), CoreError> {
    let legacy_rows: Vec<(String, String, String, String, String, String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT account_id, name, preset, base_url, sync_href, username, secret, updated_at
             FROM dav_accounts WHERE trim(sync_href, '/') <> ''",
        )?;
        let mapped = stmt.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
            ))
        })?;
        mapped.collect::<Result<_, _>>()?
    };

    for (old_id, name, preset, base_url, sync_href, username, secret, updated_at) in legacy_rows {
        let mut sync_id = format!("{old_id}::sync");
        let mut suffix = 2u32;
        while tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM dav_accounts WHERE account_id=?1)",
            [&sync_id],
            |row| row.get::<_, bool>(0),
        )? {
            sync_id = format!("{old_id}::sync-{suffix}");
            suffix += 1;
        }
        tx.execute(
            "INSERT INTO dav_accounts(account_id,name,purpose,preset,base_url,book_root_href,sync_href,username,secret,updated_at)
             VALUES (?1,?2,'sync',?3,?4,'',?5,?6,?7,?8)",
            params![sync_id, name, preset, base_url, sync_href, username, secret, updated_at],
        )?;
        tx.execute(
            "UPDATE dav_accounts SET sync_href='' WHERE account_id=?1",
            [&old_id],
        )?;
        rewrite_sync_target_account_id(tx, &old_id, &sync_id)?;
    }
    Ok(())
}

fn rewrite_sync_target_account_id(
    tx: &Transaction<'_>,
    old_account_id: &str,
    new_account_id: &str,
) -> Result<(), CoreError> {
    for table in ["sync_baselines", "sync_attempts", "sync_conflicts", "sync_aliases"] {
        let select_sql = format!("SELECT DISTINCT target_id FROM {table}");
        let targets: Vec<String> = {
            let mut stmt = tx.prepare(&select_sql)?;
            let mapped = stmt.query_map([], |row| row.get::<_, String>(0))?;
            mapped.collect::<Result<_, _>>()?
        };
        let update_sql = format!("UPDATE {table} SET target_id=?1 WHERE target_id=?2");
        for target_id in targets {
            let Ok(mut parsed) = serde_json::from_str::<Vec<serde_json::Value>>(&target_id) else {
                continue;
            };
            if parsed.len() >= 2
                && parsed[0].as_str() == Some("webdav")
                && parsed[1].as_str() == Some(old_account_id)
            {
                parsed[1] = serde_json::Value::String(new_account_id.to_owned());
                let next_target_id = serde_json::to_string(&parsed)?;
                tx.execute(&update_sql, params![next_target_id, target_id])?;
            }
        }
    }
    Ok(())
}

pub(super) fn migrate(conn: &mut Connection) -> Result<(), CoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(r#"
        CREATE TABLE IF NOT EXISTS dav_accounts (
            account_id TEXT PRIMARY KEY, name TEXT NOT NULL, purpose TEXT NOT NULL DEFAULT 'books',
            preset TEXT NOT NULL, base_url TEXT NOT NULL, book_root_href TEXT NOT NULL,
            sync_href TEXT NOT NULL, username TEXT NOT NULL, secret TEXT NOT NULL, updated_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS book_cache (
            account_id TEXT NOT NULL, href TEXT NOT NULL, etag TEXT, sha256 TEXT NOT NULL,
            size INTEGER NOT NULL, relative_path TEXT NOT NULL, cached_at TEXT NOT NULL,
            last_verified_at TEXT, stale INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (account_id, href)
        );
        CREATE TABLE IF NOT EXISTS dav_dir_cache (
            account_id TEXT NOT NULL, dir_href TEXT NOT NULL, entries_json TEXT NOT NULL,
            updated_at TEXT NOT NULL, collection_generation INTEGER NOT NULL,
            request_seq INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (account_id, dir_href)
        );
        CREATE TABLE IF NOT EXISTS dav_source_aliases (
            account_id TEXT NOT NULL,
            href TEXT NOT NULL,
            source_id TEXT NOT NULL REFERENCES sources(source_id) ON DELETE CASCADE,
            PRIMARY KEY (account_id, href)
        );
        CREATE TABLE IF NOT EXISTS sync_baselines (
            target_id TEXT PRIMARY KEY, revision TEXT NOT NULL, snapshot_json TEXT NOT NULL,
            synced_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS sync_attempts (
            target_id TEXT PRIMARY KEY, expected_revision TEXT, payload_hash TEXT NOT NULL,
            payload_json TEXT NOT NULL, created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS sync_conflicts (
            conflict_id TEXT PRIMARY KEY, target_id TEXT NOT NULL, entity_key TEXT NOT NULL,
            entity_kind TEXT NOT NULL, field TEXT NOT NULL, label TEXT NOT NULL, base_json TEXT,
            local_json TEXT NOT NULL, remote_json TEXT NOT NULL, revision TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS sync_aliases (
            target_id TEXT NOT NULL, kind TEXT NOT NULL, alias_id TEXT NOT NULL,
            canonical_id TEXT NOT NULL, PRIMARY KEY (target_id, kind, alias_id)
        );
        CREATE TABLE IF NOT EXISTS deleted_entities (
            entity_kind TEXT NOT NULL, entity_id TEXT NOT NULL, deleted_at TEXT NOT NULL,
            PRIMARY KEY (entity_kind, entity_id)
        );
    "#)?;
    let had_purpose = table_has_column(&tx, "dav_accounts", "purpose")?;
    ensure_column(&tx, "dav_accounts", "purpose", "TEXT NOT NULL DEFAULT 'books'")?;
    ensure_column(&tx, "book_cache", "generation", "INTEGER NOT NULL DEFAULT 1")?;
    ensure_column(&tx, "book_cache", "last_accessed_at", "TEXT")?;
    tx.execute(
        "UPDATE book_cache SET last_accessed_at = COALESCE(last_verified_at, cached_at) WHERE last_accessed_at IS NULL",
        [],
    )?;
    ensure_column(&tx, "dav_accounts", "collection_generation", "INTEGER NOT NULL DEFAULT 1")?;
    ensure_column(&tx, "sync_attempts", "operation_id", "TEXT")?;
    ensure_column(&tx, "sync_attempts", "device_id", "TEXT")?;
    ensure_column(&tx, "sync_attempts", "device_seq", "INTEGER")?;
    ensure_column(&tx, "dav_dir_cache", "request_seq", "INTEGER NOT NULL DEFAULT 0")?;
    ensure_column(&tx, "sources", "dav_account_id", "TEXT")?;
    ensure_column(&tx, "sources", "dav_href", "TEXT")?;
    ensure_column(&tx, "sources", "dav_etag", "TEXT")?;
    ensure_column(&tx, "sources", "content_missing", "INTEGER NOT NULL DEFAULT 0")?;
    ensure_column(&tx, "sources", "metadata_placeholder", "INTEGER NOT NULL DEFAULT 0")?;
    ensure_column(&tx, "sync_attempts", "captured_json", "TEXT")?;
    ensure_column(&tx, "sync_attempts", "aliases_json", "TEXT")?;
    ensure_column(&tx, "sync_conflicts", "remote_revision", "TEXT")?;
    if !had_purpose {
        migrate_legacy_shared_accounts(&tx)?;
    }
    tx.execute(
        "INSERT OR IGNORE INTO app_settings VALUES ('sync_offline', '0', ?1)",
        [now_utc_iso()],
    )?;
    tx.commit()?;
    Ok(())
}

impl ReaderStore {
    pub fn sync_device_id(&self) -> Result<String, CoreError> {
        self.conn.execute(
            "INSERT OR IGNORE INTO app_settings VALUES ('sync_device_id', ?1, ?2)",
            params![uuid::Uuid::new_v4().to_string(), now_utc_iso()],
        )?;
        Ok(self.conn.query_row(
            "SELECT value FROM app_settings WHERE key='sync_device_id'", [], |row| row.get(0),
        )?)
    }

    pub fn sync_offline(&self) -> Result<bool, CoreError> {
        Ok(self.conn.query_row(
            "SELECT value = '1' FROM app_settings WHERE key = 'sync_offline'",
            [], |row| row.get(0),
        )?)
    }

    pub fn set_sync_offline(&self, offline: bool) -> Result<(), CoreError> {
        self.conn.execute(
            "UPDATE app_settings SET value = ?1, updated_at = ?2 WHERE key = 'sync_offline'",
            params![if offline { "1" } else { "0" }, now_utc_iso()],
        )?;
        Ok(())
    }

    pub fn sync_schema_version(&self) -> Result<u32, CoreError> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM app_settings WHERE key = 'sync_schema_version'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(match raw.as_deref() {
            Some("1") => crate::sync::SYNC_SCHEMA_VERSION_V1,
            _ => crate::sync::SYNC_SCHEMA_VERSION_V2,
        })
    }

    pub fn set_sync_schema_version(&self, version: u32) -> Result<u32, CoreError> {
        let clamped = if version <= crate::sync::SYNC_SCHEMA_VERSION_V1 {
            crate::sync::SYNC_SCHEMA_VERSION_V1
        } else {
            crate::sync::SYNC_SCHEMA_VERSION_V2
        };
        self.set_app_setting("sync_schema_version", &clamped.to_string())?;
        Ok(clamped)
    }

    pub fn last_sync_backup_path(&self) -> Result<Option<String>, CoreError> {
        self.get_app_setting("sync_last_v1_backup")
    }

    pub fn set_last_sync_backup_path(&self, path: &str) -> Result<(), CoreError> {
        self.set_app_setting("sync_last_v1_backup", path)
    }

    pub fn book_cache_max_bytes(&self) -> Result<Option<u64>, CoreError> {
        let Some(raw) = self.get_app_setting("book_cache_max_bytes")? else {
            return Ok(None);
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        match trimmed.parse::<u64>() {
            Ok(0) | Err(_) => Ok(None),
            Ok(limit) => Ok(Some(limit)),
        }
    }

    pub fn set_book_cache_max_bytes(&self, max_bytes: Option<u64>) -> Result<Option<u64>, CoreError> {
        let normalized = max_bytes.filter(|&bytes| bytes > 0);
        let stored = normalized.map(|bytes| bytes.to_string()).unwrap_or_default();
        self.set_app_setting("book_cache_max_bytes", &stored)?;
        Ok(normalized)
    }

    /// A blank secret retains the stored value only for the same origin and username.
    /// Changing either clears it unless a replacement secret is supplied.
    pub fn save_dav_account(&self, input: DavAccountInput) -> Result<DavAccountPublic, CoreError> {
        let mut config = WebDavConfig {
            base_url: input.base_url, book_root_href: input.book_root_href,
            sync_href: input.sync_href, username: input.username, secret: input.secret,
            preset: input.preset,
        };
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let previous = self.dav_config_with_purpose(&input.account_id)?;
        if let Some((_, old_purpose)) = &previous {
            if *old_purpose != input.purpose {
                return Err(CoreError::PreconditionFailed);
            }
        }
        let previous_config = previous.as_ref().map(|(cfg, _)| cfg);
        let origin = base_url(&config)?.origin();
        if input.clear_secret {
            config.secret.clear();
        } else if let Some(old) = previous_config {
            if config.secret.is_empty() && old.username == config.username
                && base_url(old).is_ok_and(|old| old.origin() == origin)
            {
                config.secret.clone_from(&old.secret);
            }
        }
        collection_url(&config)?;
        if !safe_relative(&config.book_root_href) || !safe_relative(&config.sync_href) {
            return Err(CoreError::InvalidDavPath);
        }
        if input.purpose == DavAccountPurpose::Sync
            && (config.sync_href.trim_matches('/').is_empty() || config.sync_href.ends_with('/'))
        {
            return Err(CoreError::InvalidDavPath);
        }
        let collection_changed = input.purpose == DavAccountPurpose::Books
            && previous_config.is_some_and(|old| {
                old.preset != config.preset
                    || base_url(old).ok() != base_url(&config).ok()
                    || old.book_root_href.trim_start_matches('/') != config.book_root_href.trim_start_matches('/')
                    || old.username != config.username
            });
        let preset = match config.preset { DavPreset::Nextcloud => "nextcloud", DavPreset::Custom => "custom" };
        let purpose = purpose_to_db(input.purpose);
        tx.execute(
            "INSERT INTO dav_accounts(account_id,name,purpose,preset,base_url,book_root_href,sync_href,username,secret,updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
             ON CONFLICT(account_id) DO UPDATE SET name=excluded.name, purpose=excluded.purpose,
               preset=excluded.preset, base_url=excluded.base_url, book_root_href=excluded.book_root_href,
               sync_href=excluded.sync_href, username=excluded.username, updated_at=excluded.updated_at,
               secret=excluded.secret, collection_generation=dav_accounts.collection_generation+?11",
            params![input.account_id, input.name, purpose, preset, config.base_url, config.book_root_href,
                config.sync_href, config.username, config.secret, now_utc_iso(), collection_changed],
        )?;
        if collection_changed {
            tx.execute("DELETE FROM book_cache WHERE account_id=?1", [&input.account_id])?;
            tx.execute("DELETE FROM dav_dir_cache WHERE account_id=?1", [&input.account_id])?;
            tx.execute("DELETE FROM dav_source_aliases WHERE account_id=?1", [&input.account_id])?;
            tx.execute(
                "UPDATE sources SET dav_account_id=NULL, dav_etag=NULL, metadata_placeholder=0
                 WHERE dav_account_id=?1",
                [&input.account_id],
            )?;
        }
        tx.commit()?;
        self.list_dav_accounts()?.into_iter().find(|account| account.account_id == input.account_id)
            .ok_or_else(|| CoreError::NotFound("WebDAV account".into()))
    }

    pub fn list_dav_accounts(&self) -> Result<Vec<DavAccountPublic>, CoreError> {
        self.list_dav_accounts_by_purpose(None)
    }

    pub fn list_dav_accounts_by_purpose(
        &self,
        purpose: Option<DavAccountPurpose>,
    ) -> Result<Vec<DavAccountPublic>, CoreError> {
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<DavAccountPublic> {
            Ok(DavAccountPublic {
                account_id: row.get(0)?,
                name: row.get(1)?,
                purpose: purpose_from_db(row.get(2)?),
                preset: preset_from_db(row.get(3)?),
                base_url: row.get(4)?,
                book_root_href: row.get(5)?,
                sync_href: row.get(6)?,
                username: row.get(7)?,
                has_credential: row.get(8)?,
                updated_at: row.get(9)?,
            })
        };
        if let Some(filter) = purpose {
            let mut stmt = self.conn.prepare(
                "SELECT account_id,name,purpose,preset,base_url,book_root_href,sync_href,username,secret<>'',updated_at
                 FROM dav_accounts WHERE purpose=?1 ORDER BY name,account_id",
            )?;
            let rows = stmt.query_map([purpose_to_db(filter)], map_row)?;
            Ok(rows.collect::<Result<_, _>>()?)
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT account_id,name,purpose,preset,base_url,book_root_href,sync_href,username,secret<>'',updated_at
                 FROM dav_accounts ORDER BY name,account_id",
            )?;
            let rows = stmt.query_map([], map_row)?;
            Ok(rows.collect::<Result<_, _>>()?)
        }
    }

    pub fn dav_config(&self, account_id: &str) -> Result<Option<WebDavConfig>, CoreError> {
        Ok(self.dav_config_with_purpose(account_id)?.map(|(config, _)| config))
    }

    pub fn dav_collection_generation(&self, account_id: &str) -> Result<i64, CoreError> {
        self.conn.query_row("SELECT collection_generation FROM dav_accounts WHERE account_id=?1", [account_id], |row| row.get(0))
            .optional()?.ok_or_else(|| CoreError::NotFound("WebDAV account".into()))
    }

    pub fn next_dav_dir_cache_seq(&self) -> Result<u64, CoreError> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let current: i64 = tx.query_row(
            "SELECT CAST(value AS INTEGER) FROM app_settings WHERE key='dav_dir_cache_seq'",
            [],
            |row| row.get(0),
        ).optional()?.unwrap_or(0);
        let next = current + 1;
        tx.execute(
            "INSERT INTO app_settings(key,value,updated_at) VALUES('dav_dir_cache_seq',?1,?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
            params![next.to_string(), now_utc_iso()],
        )?;
        tx.commit()?;
        Ok(u64::try_from(next).unwrap_or(1))
    }

    pub fn save_dav_directory_cache(&self, account_id: &str, dir_href: &str, entries_json: &str, generation: i64, request_seq: u64) -> Result<(), CoreError> {
        let updated_at = now_utc_iso();
        let saved = self.conn.execute(
            "INSERT INTO dav_dir_cache(account_id,dir_href,entries_json,updated_at,collection_generation,request_seq)
             SELECT ?1,?2,?3,?4,collection_generation,?6 FROM dav_accounts WHERE account_id=?1 AND collection_generation=?5
             ON CONFLICT(account_id,dir_href) DO UPDATE SET entries_json=excluded.entries_json,
               updated_at=excluded.updated_at,collection_generation=excluded.collection_generation,request_seq=excluded.request_seq
             WHERE excluded.request_seq >= dav_dir_cache.request_seq",
            params![account_id, dir_href.trim_matches('/'), entries_json, updated_at, generation, request_seq as i64],
        )?;
        if saved == 0 {
            let valid: bool = self.conn.query_row("SELECT EXISTS(SELECT 1 FROM dav_accounts WHERE account_id=?1 AND collection_generation=?2)", params![account_id, generation], |row| row.get(0))?;
            if !valid { return Err(CoreError::PreconditionFailed); }
        }
        Ok(())
    }

    pub fn get_dav_directory_cache(&self, account_id: &str, dir_href: &str) -> Result<Option<(String, String, i64)>, CoreError> {
        Ok(self.conn.query_row(
            "SELECT c.entries_json,c.updated_at,c.collection_generation FROM dav_dir_cache c JOIN dav_accounts a
             ON a.account_id=c.account_id AND a.collection_generation=c.collection_generation
             WHERE c.account_id=?1 AND c.dir_href=?2",
            params![account_id, dir_href.trim_matches('/')],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional()?)
    }

    pub fn dav_config_with_purpose_and_generation(
        &self,
        account_id: &str,
    ) -> Result<Option<(WebDavConfig, DavAccountPurpose, i64)>, CoreError> {
        Ok(self.conn.query_row(
            "SELECT base_url,book_root_href,sync_href,username,secret,preset,purpose,collection_generation
             FROM dav_accounts WHERE account_id=?1",
            [account_id], |row| Ok((
                WebDavConfig {
                    base_url: row.get(0)?, book_root_href: row.get(1)?, sync_href: row.get(2)?,
                    username: row.get(3)?, secret: row.get(4)?, preset: preset_from_db(row.get(5)?),
                },
                purpose_from_db(row.get(6)?),
                row.get(7)?,
            )),
        ).optional()?)
    }

    pub fn dav_config_with_purpose(
        &self,
        account_id: &str,
    ) -> Result<Option<(WebDavConfig, DavAccountPurpose)>, CoreError> {
        Ok(self.dav_config_with_purpose_and_generation(account_id)?.map(|(cfg, purpose, _)| (cfg, purpose)))
    }

    pub fn bind_dav_source(&self, source_id: &str, account_id: &str, href: &str) -> Result<(), CoreError> {
        write_dav_binding(&self.conn, source_id, account_id, href)
    }

    pub fn dav_source_binding(&self, source_id: &str) -> Result<Option<DavSourceBinding>, CoreError> {
        Ok(self.conn.query_row(
            "SELECT dav_account_id,dav_href,content_missing FROM sources WHERE source_id=?1",
            [source_id], |row| Ok(DavSourceBinding {
                account_id: row.get(0)?, href: row.get(1)?, content_missing: row.get(2)?,
            }),
        ).optional()?)
    }

    pub fn dav_href_is_imported(&self, account_id: &str, href: &str) -> Result<bool, CoreError> {
        let href = href.trim_start_matches('/');
        if !safe_relative(href) || href.is_empty() { return Err(CoreError::InvalidDavPath); }
        Ok(self.conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM sources WHERE dav_account_id=?1 AND dav_href=?2
                UNION ALL
                SELECT 1 FROM dav_source_aliases WHERE account_id=?1 AND href=?2
            )",
            params![account_id, href],
            |row| row.get(0),
        )?)
    }

    pub fn import_dav_metadata_record(
        &mut self,
        account_id: &str,
        href: &str,
        display_name: &str,
        size: Option<u64>,
        cached: Option<(&str, &str)>,
        expected_generation: Option<i64>,
        etag: Option<&str>,
    ) -> Result<bool, CoreError> {
        let href = href.trim_start_matches('/');
        if !safe_relative(href) || href.is_empty() { return Err(CoreError::InvalidDavPath); }
        let decoded_leaf = href.rsplit('/').next().and_then(crate::webdav::decode_segment).unwrap_or_default();
        let extension = decoded_leaf.rsplit('.').next()
            .filter(|_| decoded_leaf.contains('.'))
            .unwrap_or("")
            .to_ascii_lowercase();
        let provider = match extension.as_str() { "epub" => "local-epub", "pdf" => "local-pdf", "txt" => "local-txt", _ => return Ok(false) };
        let (current_gen, already_imported): (Option<i64>, bool) = self.conn.query_row(
            "SELECT
                (SELECT collection_generation FROM dav_accounts WHERE account_id=?1),
                EXISTS(
                    SELECT 1 FROM sources WHERE dav_account_id=?1 AND dav_href=?2
                    UNION ALL
                    SELECT 1 FROM dav_source_aliases WHERE account_id=?1 AND href=?2
                )",
            params![account_id, href],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if let Some(expected) = expected_generation {
            if current_gen != Some(expected) {
                return Err(CoreError::PreconditionFailed);
            }
        }
        if already_imported {
            return Ok(false);
        }
        let title_source = if display_name.trim().is_empty() { decoded_leaf.as_str() } else { display_name };
        let fallback_title = std::path::Path::new(title_source).file_stem().and_then(|value| value.to_str()).unwrap_or(title_source);
        let inspected = if let Some((path, hash)) = cached {
            let info = crate::local::inspect_local_file(std::path::Path::new(path))?;
            if info.file_hash != hash {
                return Err(CoreError::IntegrityMismatch);
            }
            Some(info)
        } else {
            None
        };
        let title = inspected.as_ref().and_then(|info| info.title.as_deref()).filter(|value| !value.trim().is_empty()).unwrap_or(fallback_title);
        let author = inspected.as_ref().and_then(|info| info.author.as_deref()).filter(|value| !value.trim().is_empty()).unwrap_or("");
        let language = inspected.as_ref().and_then(|info| info.language.as_deref());
        let detected_direction = inspected.as_ref().and_then(|info| info.detected_direction);
        let series_name = inspected.as_ref().and_then(|info| info.series_name.as_deref()).filter(|value| !value.trim().is_empty());
        let volume_number = inspected.as_ref().and_then(|info| info.volume_number.as_deref()).filter(|value| !value.trim().is_empty());
        let identity = if let Some(info) = &inspected {
            info.identity_key
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{provider}:sha256:{}", &info.file_hash[..info.file_hash.len().min(24)]))
        } else {
            format!("webdav:{account_id}:{href}")
        };
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        if let Some(expected) = expected_generation {
            let current: Option<i64> = tx.query_row(
                "SELECT collection_generation FROM dav_accounts WHERE account_id=?1",
                [account_id],
                |row| row.get(0),
            ).optional()?;
            if current != Some(expected) {
                return Err(CoreError::PreconditionFailed);
            }
        }
        let exists: bool = tx.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM sources WHERE dav_account_id=?1 AND dav_href=?2
                UNION ALL
                SELECT 1 FROM dav_source_aliases WHERE account_id=?1 AND href=?2
            )",
            params![account_id, href], |row| row.get(0),
        )?;
        if exists { return Ok(false); }
        if let Some((path, hash)) = cached {
            let collision: Option<(String, String, bool, Option<String>, String)> = tx.query_row(
                "SELECT source_id, work_id, content_missing, dav_account_id, url FROM sources
                 WHERE file_hash=?1 AND provider_id=?2 AND (dav_account_id=?3 OR dav_account_id IS NULL)
                 ORDER BY content_missing ASC,
                          CASE WHEN dav_account_id=?3 THEN 0 ELSE 1 END,
                          created_at ASC, source_id ASC LIMIT 1",
                params![hash, provider, account_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            ).optional()?;
            if let Some((existing_id, existing_work_id, existing_missing, existing_dav_account, existing_url)) = collision {
                let still_cached: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM book_cache WHERE account_id=?1 AND href=?2 AND sha256=?3 AND stale=0)",
                    params![account_id, href, hash],
                    |row| row.get(0),
                )?;
                if !still_cached {
                    return Err(CoreError::PreconditionFailed);
                }
                if existing_dav_account.is_none() {
                    write_cached_dav_binding(&tx, &existing_id, account_id, href, Some(hash))?;
                } else {
                    tx.execute(
                        "INSERT INTO dav_source_aliases(account_id,href,source_id) VALUES(?1,?2,?3)
                         ON CONFLICT(account_id,href) DO UPDATE SET source_id=excluded.source_id",
                        params![account_id, href, existing_id],
                    )?;
                }
                if existing_missing || !std::path::Path::new(&existing_url).is_file() {
                    let now = now_utc_iso();
                    tx.execute(
                        "UPDATE sources
                         SET url=?1,
                             file_size=COALESCE(?2, file_size),
                             detected_direction=COALESCE(?3, detected_direction),
                             updated_at=?4,
                             content_missing=0,
                             metadata_placeholder=0,
                             dav_etag=NULL
                         WHERE source_id=?5",
                        params![
                            path,
                            inspected.as_ref().map(|info| info.file_size).or(size).and_then(|v| i64::try_from(v).ok()),
                            detected_direction.map(|d| d.as_str()),
                            now,
                            existing_id,
                        ],
                    )?;
                }
                tx.commit()?;
                if let Some(cover) = inspected.as_ref().and_then(|info| info.cover_data_url.as_deref()) {
                    let _ = self.backfill_work_cover_data_url(&existing_work_id, cover);
                }
                return Ok(false);
            }
        }
        let work_id = uuid::Uuid::new_v4().to_string();
        let (stored_cover, mut temp_cover) = match inspected.as_ref().and_then(|info| info.cover_data_url.as_deref()) {
            Some(cover) => match self.write_cover(&work_id, cover) {
                Ok((stored, guard)) => (Some(stored), guard),
                Err(CoreError::UnsupportedFormat { .. }) => (None, TempCover(None)),
                Err(err) => return Err(err),
            },
            None => (None, TempCover(None)),
        };
        let now = now_utc_iso();
        let edition_id = uuid::Uuid::new_v4().to_string();
        let source_id = uuid::Uuid::new_v4().to_string();
        let resolved_series = match series_name {
            Some(raw) => super::resolve_or_create_series_tx(&tx, raw, &now)?,
            None => None,
        };
        tx.execute(
            "INSERT INTO works(work_id,title,author,status,series_id,series_name,series_updated_at,volume_number,cover_path,cover_sha256,cover_mime,cover_updated_at,created_at,updated_at)
             VALUES(?1,?2,?3,'unread',?4,?5,?6,?7,?8,?9,?10,?11,?12,?12)",
            params![
                work_id,
                title,
                author,
                resolved_series.as_ref().map(|(sid, _)| sid.as_str()),
                resolved_series.as_ref().map(|(_, name)| name.as_str()),
                resolved_series.as_ref().map(|_| now.as_str()),
                volume_number,
                stored_cover.as_ref().map(|c| c.path.to_string_lossy().into_owned()),
                stored_cover.as_ref().map(|c| c.sha256.as_str()),
                stored_cover.as_ref().map(|c| c.mime),
                stored_cover.as_ref().map(|_| now.as_str()),
                now,
            ],
        )?;
        tx.execute(
            "INSERT INTO editions(edition_id,work_id,label,created_at) VALUES(?1,?2,'原版',?3)",
            params![edition_id, work_id, now],
        )?;
        if let Some((path, hash)) = cached {
            tx.execute(
                "INSERT INTO sources(source_id,work_id,edition_id,provider_id,identity_key,title,author,url,language,
                  detected_direction,direction_pref,created_at,updated_at,file_hash,file_size,content_missing,metadata_placeholder)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'auto',?11,?11,?12,?13,0,0)",
                params![
                    source_id, work_id, edition_id, provider, identity, title, author, path, language,
                    detected_direction.map(|d| d.as_str()), now, hash,
                    inspected.as_ref().map(|info| info.file_size).or(size).and_then(|v| i64::try_from(v).ok()),
                ],
            )?;
            write_cached_dav_binding(&tx, &source_id, account_id, href, Some(hash))?;
        } else {
            let strong_etag = etag.filter(|value| crate::webdav::is_strong_etag(value));
            tx.execute(
                "INSERT INTO sources(source_id,work_id,edition_id,provider_id,identity_key,title,author,url,
                  direction_pref,created_at,updated_at,file_size,dav_account_id,dav_href,dav_etag,content_missing,metadata_placeholder)
                 VALUES(?1,?2,?3,?4,?5,?6,'','','auto',?7,?7,?8,?9,?10,?11,1,1)",
                params![source_id, work_id, edition_id, provider, identity, title, now, size.and_then(|v| i64::try_from(v).ok()), account_id, href, strong_etag],
            )?;
        }
        tx.commit()?;
        temp_cover.0.take();
        Ok(true)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DavSourceBinding {
    pub account_id: Option<String>,
    pub href: Option<String>,
    pub content_missing: bool,
}

pub(super) fn write_cached_dav_binding(
    conn: &Connection, source_id: &str, account_id: &str, href: &str, file_hash: Option<&str>,
) -> Result<(), CoreError> {
    let present: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM book_cache WHERE account_id=?1 AND href=?2 AND sha256=?3)",
        params![account_id, href.trim_start_matches('/'), file_hash],
        |row| row.get(0),
    )?;
    if !present {
        return Err(CoreError::PreconditionFailed);
    }
    write_dav_binding(conn, source_id, account_id, href)
}

pub(super) fn write_dav_binding(
    conn: &Connection, source_id: &str, account_id: &str, href: &str,
) -> Result<(), CoreError> {
    if href.trim_start_matches('/').is_empty() || !safe_relative(href) {
        return Err(CoreError::InvalidDavPath);
    }
    if conn.execute(
        "UPDATE sources SET dav_account_id=?2, dav_href=?3 WHERE source_id=?1",
        params![source_id, account_id, href.trim_start_matches('/')],
    )? == 0 {
        return Err(CoreError::NotFound("source".into()));
    }
    Ok(())
}

fn preset_from_db(value: String) -> DavPreset {
    if value == "nextcloud" { DavPreset::Nextcloud } else { DavPreset::Custom }
}

fn purpose_to_db(purpose: DavAccountPurpose) -> &'static str {
    match purpose {
        DavAccountPurpose::Books => "books",
        DavAccountPurpose::Sync => "sync",
    }
}

fn purpose_from_db(value: String) -> DavAccountPurpose {
    if value == "sync" { DavAccountPurpose::Sync } else { DavAccountPurpose::Books }
}

