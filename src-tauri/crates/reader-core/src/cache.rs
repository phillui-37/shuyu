use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::file_lock::{lock_exclusive, try_lock_exclusive};
use crate::store::now_utc_iso;
use crate::webdav::{decode_segment, is_strong_etag, safe_relative, WebDavClient};
use crate::{CoreError, ReaderStore};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedBookEntry {
    pub account_id: String,
    pub href: String,
    pub etag: Option<String>,
    pub sha256: String,
    pub size: u64,
    pub path: PathBuf,
    pub cached_at: String,
    pub last_verified_at: Option<String>,
    #[serde(default)]
    pub last_accessed_at: Option<String>,
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookCacheStatus {
    pub total_bytes: u64,
    pub blob_count: usize,
    pub entry_count: usize,
    pub max_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookCachePruneReport {
    pub removed_entries: usize,
    pub removed_blobs: usize,
    pub freed_bytes: u64,
    pub affected_source_ids: Vec<String>,
    pub exceeds_limit: bool,
    pub status: BookCacheStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheResult {
    pub entry: CachedBookEntry,
    pub refresh_error: Option<String>,
}

pub struct BookCache {
    root: PathBuf,
}

struct Part(PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct HashWriter {
    file: File,
    hash: Sha256,
}

impl Write for HashWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.file.write(bytes)?;
        self.hash.update(&bytes[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

fn verified(path: &Path, size: u64, sha256: &str) -> bool {
    let Ok(mut file) = File::open(path) else { return false };
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash).is_ok_and(|bytes| bytes == size)
        && format!("{:x}", hash.finalize()) == sha256
}

impl BookCache {
    pub fn new(data_dir: &Path) -> Result<Self, CoreError> {
        let cache = Self { root: data_dir.join("cache").join("books") };
        fs::create_dir_all(cache.root.join(".tmp"))?;
        cache.cleanup_orphan_parts()?;
        Ok(cache)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn relative_name_for_path(&self, file_path: &Path) -> Option<String> {
        if file_path.parent() != Some(self.root.as_path()) {
            return None;
        }
        let name = file_path.file_name()?.to_str()?;
        let ext = file_path.extension()?.to_str()?;
        if !matches!(ext, "epub" | "pdf" | "txt") {
            return None;
        }
        Some(name.to_owned())
    }

    // Serialize opening a new part and acquiring its lock with orphan scanning.
    fn lock_parts_directory(&self) -> Result<File, CoreError> {
        let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false)
            .open(self.root.join(".tmp").join("parts.lock"))?;
        lock_exclusive(&lock)?;
        Ok(lock)
    }

    pub fn cleanup_orphan_parts(&self) -> Result<(), CoreError> {
        let _directory = self.lock_parts_directory()?;
        for entry in fs::read_dir(self.root.join(".tmp"))? {
            let path = entry?.path();
            if !path.extension().is_some_and(|ext| ext == "part") { continue; }
            let file = match OpenOptions::new().read(true).write(true).open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            match try_lock_exclusive(&file) {
                Ok(()) => match fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                },
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(error)) => return Err(error.into()),
            }
        }
        Ok(())
    }

    /// List cache metadata without opening book blobs. Integrity is checked on use.
    pub fn list_cached_metadata(
        &self, store: &ReaderStore, account_id: &str,
    ) -> Result<HashMap<String, CachedBookEntry>, CoreError> {
        let mut stmt = store.conn.prepare(
            "SELECT etag,sha256,size,relative_path,cached_at,last_verified_at,stale,last_accessed_at,href
             FROM book_cache WHERE account_id=?1",
        )?;
        let rows = stmt.query_map([account_id], |row| self.cached_entry(row, account_id, row.get(8)?))?;
        let mut entries = HashMap::new();
        for row in rows {
            let entry = row?;
            if self.valid_blob_path(&entry)
                && fs::metadata(&entry.path).is_ok_and(|metadata| metadata.is_file() && metadata.len() == entry.size)
            {
                entries.insert(entry.href.clone(), entry);
            }
        }
        Ok(entries)
    }

    fn cached_entry(
        &self, row: &rusqlite::Row<'_>, account_id: &str, href: String,
    ) -> rusqlite::Result<CachedBookEntry> {
        let name: String = row.get(3)?;
        Ok(CachedBookEntry {
            account_id: account_id.into(), href, etag: row.get(0)?,
            sha256: row.get(1)?, size: row.get(2)?, path: self.root.join(name),
            cached_at: row.get(4)?, last_verified_at: row.get(5)?, stale: row.get(6)?,
            last_accessed_at: row.get(7)?,
        })
    }

    fn valid_blob_path(&self, entry: &CachedBookEntry) -> bool {
        entry.path.parent() == Some(self.root.as_path())
            && entry.path.extension().and_then(|ext| ext.to_str())
                .is_some_and(|ext| matches!(ext, "epub" | "pdf" | "txt"))
            && entry.path.file_stem().is_some_and(|stem| stem == entry.sha256.as_str())
    }

    pub fn resolve_cached_path(
        &self, store: &ReaderStore, account_id: &str, href: &str,
    ) -> Result<Option<CachedBookEntry>, CoreError> {
        if !safe_relative(href) {
            return Err(CoreError::InvalidDavPath);
        }
        let href = href.trim_start_matches('/');
        let entry = store.conn.query_row(
            "SELECT etag,sha256,size,relative_path,cached_at,last_verified_at,stale,last_accessed_at
             FROM book_cache WHERE account_id=?1 AND href=?2",
            params![account_id, href],
            |row| self.cached_entry(row, account_id, href.into()),
        ).optional()?;
        Ok(entry.filter(|entry| {
            self.valid_blob_path(entry) && verified(&entry.path, entry.size, &entry.sha256)
        }))
    }

    /// Use a listing's content length as `expected_size` when available.
    /// Without a response Content-Length, publication requires a known size or digest.
    #[allow(clippy::too_many_arguments)]
    pub fn ensure_cached<F: FnMut(u64, Option<u64>)>(
        &self, store: &ReaderStore, client: &WebDavClient, account_id: &str, href: &str,
        expected_etag: Option<&str>, expected_sha256: Option<&str>, expected_size: Option<u64>, force_refresh: bool, on_progress: F,
    ) -> Result<CacheResult, CoreError> {
        self.ensure_cached_with_size_hint(
            store, client, account_id, href, expected_etag, expected_sha256, expected_size,
            expected_size.map(|size| (size, expected_etag)),
            force_refresh, on_progress,
        )
    }

    /// Variant of `ensure_cached` that accepts a completeness size hint `(size, required_strong_etag)`.
    /// When `required_strong_etag` is `Some(etag)`, the hint only proves completeness when the
    /// response carries the same strong ETag. When `None` (live listing from an ETag-less server),
    /// the hint only applies when the response also carries no ETag.
    #[allow(clippy::too_many_arguments)]
    pub fn ensure_cached_with_size_hint<F: FnMut(u64, Option<u64>)>(
        &self, store: &ReaderStore, client: &WebDavClient, account_id: &str, href: &str,
        expected_etag: Option<&str>, expected_sha256: Option<&str>, expected_size: Option<u64>,
        completeness_hint: Option<(u64, Option<&str>)>, force_refresh: bool, on_progress: F,
    ) -> Result<CacheResult, CoreError> {
        let initial = store.conn.unchecked_transaction()?;
        let previous = self.resolve_cached_path(store, account_id, href)?;
        let href = href.trim_start_matches('/');
        let generations = || -> Result<(Option<i64>, Option<i64>), CoreError> {
            Ok(store.conn.query_row(
                "SELECT (SELECT collection_generation FROM dav_accounts WHERE account_id=?1),
                        (SELECT generation FROM book_cache WHERE account_id=?1 AND href=?2)",
                params![account_id, href], |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        };
        let matches_collection = || -> Result<bool, CoreError> {
            match store.dav_config(account_id)? {
                Some(config) => client.matches_book_root(&config),
                None => Ok(true),
            }
        };
        let matches_validators = |entry: &CachedBookEntry| {
            expected_etag.is_none_or(|etag| is_strong_etag(etag) && entry.etag.as_deref() == Some(etag))
                && expected_size.is_none_or(|size| size == entry.size)
                && expected_sha256.is_none_or(|hash| entry.sha256.eq_ignore_ascii_case(hash))
        };
        let winning_entry = || {
            self.resolve_cached_path(store, account_id, href)?
                .filter(&matches_validators)
                .ok_or(CoreError::PreconditionFailed)
        };
        let (collection_generation, generation) = generations()?;
        if !matches_collection()? {
            return Err(CoreError::PreconditionFailed);
        }
        initial.commit()?;
        if let Some(entry) = &previous {
            if !force_refresh && !entry.stale && matches_validators(entry) {
                let accessed = now_utc_iso();
                let _ = store.conn.execute(
                    "UPDATE book_cache SET last_accessed_at=?1 WHERE account_id=?2 AND href=?3",
                    params![accessed, account_id, href],
                );
                let mut hit = entry.clone();
                hit.last_accessed_at = Some(accessed);
                return Ok(CacheResult { entry: hit, refresh_error: None });
            }
        }

        let download = || -> Result<CachedBookEntry, CoreError> {
            if store.sync_offline()? { return Err(CoreError::Offline); }
            if expected_etag.is_some_and(|etag| !is_strong_etag(etag)) {
                return Err(CoreError::WeakValidator);
            }
            let filename = href.rsplit('/').next().and_then(decode_segment).unwrap_or_default();
            let extension = filename.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase())
                .filter(|ext| matches!(ext.as_str(), "epub" | "pdf" | "txt"))
                .ok_or_else(|| CoreError::UnsupportedFormat {
                    path: "WebDAV book".into(), detail: "Expected EPUB, PDF or TXT".into(),
                })?;
            let directory = self.lock_parts_directory()?;
            let part = Part(self.root.join(".tmp").join(format!("{}.part", Uuid::new_v4())));
            let mut writer = HashWriter {
                file: OpenOptions::new().write(true).create_new(true).open(&part.0)?,
                hash: Sha256::new(),
            };
            lock_exclusive(&writer.file)?;
            drop(directory);
            let meta = client.download_to_writer(href, &mut writer, on_progress)?;
            let hint_verified = completeness_hint.is_some_and(|(hint_size, required_etag)| {
                hint_size == meta.received_bytes
                    && match required_etag {
                        Some(expected) => {
                            is_strong_etag(expected)
                                && meta.etag.as_deref().is_some_and(|actual| is_strong_etag(actual) && actual == expected)
                        }
                        None => !meta.has_etag_header,
                    }
            });
            let length_verified = (meta.framed_complete && meta.content_length == Some(meta.received_bytes))
                || hint_verified;
            if meta.received_bytes == 0
                || expected_size.is_some_and(|size| size != meta.received_bytes)
                || (!length_verified && expected_sha256.is_none())
            {
                return Err(CoreError::IncompleteTransfer);
            }
            if let Some(expected) = expected_etag {
                let actual = meta.etag.as_deref().filter(|etag| is_strong_etag(etag))
                    .ok_or(CoreError::WeakValidator)?;
                if actual != expected { return Err(CoreError::PreconditionFailed); }
            }
            let sha256 = format!("{:x}", writer.hash.finalize());
            if expected_sha256.is_some_and(|hash| !sha256.eq_ignore_ascii_case(hash)) {
                return Err(CoreError::IntegrityMismatch);
            }
            writer.file.sync_all()?;
            let tx = Transaction::new_unchecked(&store.conn, TransactionBehavior::Immediate)?;
            let (current_collection, current_generation) = generations()?;
            if current_collection != collection_generation || !matches_collection()? {
                return Err(CoreError::PreconditionFailed);
            }
            if current_generation != generation {
                return winning_entry();
            }
            let name = format!("{sha256}.{extension}");
            let path = self.root.join(&name);
            // A same-volume hard link publishes atomically without replacing a concurrent writer.
            // Fall back to rename on platforms where SELinux or filesystem policy denies hard links (e.g. Android).
            match fs::hard_link(&part.0, &path) {
                Ok(()) => {},
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::AlreadyExists
                            | io::ErrorKind::PermissionDenied
                            | io::ErrorKind::Unsupported
                    ) =>
                {
                    if !verified(&path, meta.received_bytes, &sha256) {
                        // Repair a missing/corrupt blob or publish via atomic rename when hard links are disallowed.
                        fs::rename(&part.0, &path)?;
                    }
                },
                Err(error) => return Err(error.into()),
            }
            // Windows file locks also cover the hard-linked name. Release the lock
            // before committing the row so readers can verify the published blob.
            drop(writer.file);
            let now = now_utc_iso();
            tx.execute(
                "INSERT INTO book_cache(account_id,href,etag,sha256,size,relative_path,cached_at,last_verified_at,last_accessed_at,stale)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?7,?7,0)
                 ON CONFLICT(account_id,href) DO UPDATE SET etag=excluded.etag,sha256=excluded.sha256,
                   size=excluded.size,relative_path=excluded.relative_path,cached_at=excluded.cached_at,
                   last_verified_at=excluded.last_verified_at,last_accessed_at=excluded.last_accessed_at,
                   stale=0,generation=book_cache.generation+1",
                params![account_id, href, meta.etag, sha256, meta.received_bytes, name, now],
            )?;
            tx.commit()?;
            Ok(CachedBookEntry {
                account_id: account_id.into(), href: href.into(), etag: meta.etag, sha256,
                size: meta.received_bytes, path, cached_at: now.clone(), last_verified_at: Some(now.clone()),
                last_accessed_at: Some(now), stale: false,
            })
        };

        match (download(), previous) {
            (Ok(entry), _) => Ok(CacheResult { entry, refresh_error: None }),
            (Err(error), Some(_)) => {
                let tx = Transaction::new_unchecked(&store.conn, TransactionBehavior::Immediate)?;
                let (current_collection, current_generation) = generations()?;
                if current_collection != collection_generation || !matches_collection()? {
                    return Err(CoreError::PreconditionFailed);
                }
                if current_generation != generation {
                    let entry = winning_entry()?;
                    tx.commit()?;
                    return Ok(CacheResult { entry, refresh_error: None });
                }
                tx.execute(
                    "UPDATE book_cache SET stale=1 WHERE account_id=?1 AND href=?2 AND generation=?3",
                    params![account_id, href, generation],
                )?;
                let refresh_error = Some(error.error_code().into());
                let entry = self.resolve_cached_path(store, account_id, href)?.ok_or(error)?;
                tx.commit()?;
                Ok(CacheResult { entry, refresh_error })
            }
            (Err(error), _) => Err(error),
        }
    }

    pub fn touch_accessed(
        &self, store: &ReaderStore, account_id: &str, href: &str,
    ) -> Result<bool, CoreError> {
        if !safe_relative(href) {
            return Err(CoreError::InvalidDavPath);
        }
        let href = href.trim_start_matches('/');
        let updated = store.conn.execute(
            "UPDATE book_cache SET last_accessed_at=?1 WHERE account_id=?2 AND href=?3",
            params![now_utc_iso(), account_id, href],
        )?;
        Ok(updated > 0)
    }

    pub fn touch_accessed_by_path(
        &self, store: &ReaderStore, file_path: &Path,
    ) -> Result<bool, CoreError> {
        let Some(name) = self.relative_name_for_path(file_path) else {
            return Ok(false);
        };
        let updated = store.conn.execute(
            "UPDATE book_cache SET last_accessed_at=?1 WHERE relative_path=?2",
            params![now_utc_iso(), name],
        )?;
        Ok(updated > 0)
    }

    pub fn status(&self, store: &ReaderStore) -> Result<BookCacheStatus, CoreError> {
        let max_bytes = store.book_cache_max_bytes()?;
        let mut stmt = store.conn.prepare(
            "SELECT relative_path, sha256, size FROM book_cache",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u64>(2)?,
            ))
        })?;
        let mut unique_blobs: HashMap<String, u64> = HashMap::new();
        let mut entry_count = 0usize;
        for row in rows {
            let (relative_path, sha256, size) = row?;
            let path = self.root.join(&relative_path);
            let valid = path.parent() == Some(self.root.as_path())
                && path.extension().and_then(|ext| ext.to_str())
                    .is_some_and(|ext| matches!(ext, "epub" | "pdf" | "txt"))
                && path.file_stem().is_some_and(|stem| stem == sha256.as_str());
            if !valid {
                continue;
            }
            if let Ok(meta) = fs::metadata(&path) {
                if meta.is_file() {
                    entry_count += 1;
                    unique_blobs.entry(relative_path).or_insert_with(|| {
                        if meta.len() > 0 { meta.len() } else { size }
                    });
                }
            }
        }
        let total_bytes = unique_blobs.values().copied().sum();
        Ok(BookCacheStatus {
            total_bytes,
            blob_count: unique_blobs.len(),
            entry_count,
            max_bytes,
        })
    }

    fn protected_relative_names(&self, protected_paths: &[PathBuf]) -> HashSet<String> {
        protected_paths
            .iter()
            .filter_map(|path| self.relative_name_for_path(path))
            .collect()
    }

    fn mark_sources_missing_for_blobs(
        &self,
        tx: &Transaction<'_>,
        removed_relative_names: &HashSet<String>,
    ) -> Result<Vec<String>, CoreError> {
        if removed_relative_names.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = tx.prepare(
            "SELECT source_id, url FROM sources WHERE content_missing = 0 AND url <> ''",
        )?;
        let candidates: Vec<(String, String)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        drop(stmt);

        let mut affected = Vec::new();
        for (source_id, url) in candidates {
            if self
                .relative_name_for_path(Path::new(&url))
                .is_some_and(|name| removed_relative_names.contains(&name))
            {
                // Device-local availability flip only; do not bump updated_at or synced fields.
                tx.execute(
                    "UPDATE sources SET content_missing = 1 WHERE source_id = ?1",
                    [&source_id],
                )?;
                affected.push(source_id);
            }
        }
        Ok(affected)
    }

    fn unlink_blob(&self, relative_name: &str) -> Result<Option<u64>, CoreError> {
        let path = self.root.join(relative_name);
        if path.parent() != Some(self.root.as_path()) {
            return Ok(None);
        }
        let len = fs::metadata(&path).ok().filter(|m| m.is_file()).map_or(0, |m| m.len());
        match fs::remove_file(&path) {
            Ok(()) => Ok(Some(len)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn prune_orphan_blobs_in_tx(
        &self,
        tx: &Transaction<'_>,
        protected: &HashSet<String>,
    ) -> Result<(usize, u64), CoreError> {
        let mut referenced: HashSet<String> = HashSet::new();
        {
            let mut stmt = tx.prepare("SELECT DISTINCT relative_path FROM book_cache")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            for row in rows {
                referenced.insert(row?);
            }
        }
        {
            let mut stmt = tx.prepare(
                "SELECT url FROM sources WHERE content_missing = 0 AND url <> ''",
            )?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            for row in rows {
                let url = row?;
                if let Some(name) = self.relative_name_for_path(Path::new(&url)) {
                    referenced.insert(name);
                }
            }
        }
        let mut removed = 0usize;
        let mut freed = 0u64;
        for entry in fs::read_dir(&self.root)? {
            let path = entry?.path();
            let Some(name) = self.relative_name_for_path(&path) else {
                continue;
            };
            if referenced.contains(&name) || protected.contains(&name) {
                continue;
            }
            if let Some(bytes) = self.unlink_blob(&name)? {
                removed += 1;
                freed = freed.saturating_add(bytes);
            }
        }
        Ok((removed, freed))
    }

    pub fn clear_entry(
        &self,
        store: &ReaderStore,
        account_id: &str,
        href: &str,
        protected_paths: &[PathBuf],
    ) -> Result<BookCachePruneReport, CoreError> {
        if !safe_relative(href) {
            return Err(CoreError::InvalidDavPath);
        }
        let href = href.trim_start_matches('/');
        let protected = self.protected_relative_names(protected_paths);
        let tx = Transaction::new_unchecked(&store.conn, TransactionBehavior::Immediate)?;
        let existing: Option<(String, u64)> = tx
            .query_row(
                "SELECT relative_path, size FROM book_cache WHERE account_id=?1 AND href=?2",
                params![account_id, href],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((relative_path, _recorded_size)) = existing else {
            tx.commit()?;
            let status = self.status(store)?;
            let exceeds_limit = status.max_bytes.is_some_and(|cap| status.total_bytes > cap);
            return Ok(BookCachePruneReport {
                removed_entries: 0,
                removed_blobs: 0,
                freed_bytes: 0,
                affected_source_ids: Vec::new(),
                exceeds_limit,
                status,
            });
        };
        if protected.contains(&relative_path) {
            return Err(CoreError::PreconditionFailed);
        }
        let removed_entries = tx.execute(
            "DELETE FROM book_cache WHERE account_id=?1 AND href=?2",
            params![account_id, href],
        )?;
        let remaining_refs: i64 = tx.query_row(
            "SELECT COUNT(1) FROM book_cache WHERE relative_path=?1",
            [&relative_path],
            |row| row.get(0),
        )?;
        let (removed_blobs, freed_bytes, affected_source_ids) = if remaining_refs == 0 {
            let mut removed_set = HashSet::new();
            removed_set.insert(relative_path.clone());
            let affected = self.mark_sources_missing_for_blobs(&tx, &removed_set)?;
            // Unlink under the Immediate writer lock so concurrent ensure_cached cannot publish
            // the same SHA-256 blob between commit and unlink.
            match self.unlink_blob(&relative_path)? {
                Some(bytes) => (1, bytes, affected),
                None => (0, 0, affected),
            }
        } else {
            (0, 0, Vec::new())
        };
        tx.commit()?;

        let status = self.status(store)?;
        let exceeds_limit = status.max_bytes.is_some_and(|cap| status.total_bytes > cap);
        Ok(BookCachePruneReport {
            removed_entries,
            removed_blobs,
            freed_bytes,
            affected_source_ids,
            exceeds_limit,
            status,
        })
    }

    pub fn clear_all(
        &self,
        store: &ReaderStore,
        protected_paths: &[PathBuf],
    ) -> Result<BookCachePruneReport, CoreError> {
        let protected = self.protected_relative_names(protected_paths);
        let tx = Transaction::new_unchecked(&store.conn, TransactionBehavior::Immediate)?;
        let all_rows: Vec<(String, String, String)> = {
            let mut stmt = tx.prepare("SELECT account_id, href, relative_path FROM book_cache")?;
            let mapped = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
            mapped.collect::<Result<_, _>>()?
        };
        let mut removed_entries = 0usize;
        let mut removed_rel_names: HashSet<String> = HashSet::new();
        for (account_id, href, rel_name) in all_rows {
            if protected.contains(&rel_name) {
                continue;
            }
            removed_entries += tx.execute(
                "DELETE FROM book_cache WHERE account_id=?1 AND href=?2",
                params![account_id, href],
            )?;
            removed_rel_names.insert(rel_name);
        }
        let affected_source_ids = self.mark_sources_missing_for_blobs(&tx, &removed_rel_names)?;

        let mut removed_blobs = 0usize;
        let mut freed_bytes = 0u64;
        for rel_name in &removed_rel_names {
            if let Some(bytes) = self.unlink_blob(rel_name)? {
                removed_blobs += 1;
                freed_bytes = freed_bytes.saturating_add(bytes);
            }
        }
        let (orphan_blobs, orphan_bytes) = self.prune_orphan_blobs_in_tx(&tx, &protected)?;
        removed_blobs += orphan_blobs;
        freed_bytes = freed_bytes.saturating_add(orphan_bytes);
        tx.commit()?;

        let status = self.status(store)?;
        let exceeds_limit = status.max_bytes.is_some_and(|cap| status.total_bytes > cap);
        Ok(BookCachePruneReport {
            removed_entries,
            removed_blobs,
            freed_bytes,
            affected_source_ids,
            exceeds_limit,
            status,
        })
    }

    pub fn enforce_capacity(
        &self,
        store: &ReaderStore,
        pinned_paths: &[PathBuf],
    ) -> Result<BookCachePruneReport, CoreError> {
        let Some(max_bytes) = store.book_cache_max_bytes()? else {
            let status = self.status(store)?;
            return Ok(BookCachePruneReport {
                removed_entries: 0,
                removed_blobs: 0,
                freed_bytes: 0,
                affected_source_ids: Vec::new(),
                exceeds_limit: false,
                status,
            });
        };

        let pinned = self.protected_relative_names(pinned_paths);
        let tx = Transaction::new_unchecked(&store.conn, TransactionBehavior::Immediate)?;
        let (orphan_blobs, orphan_bytes) = self.prune_orphan_blobs_in_tx(&tx, &pinned)?;
        let grouped: Vec<(String, String, String, u64)> = {
            let mut stmt = tx.prepare(
                "SELECT relative_path,
                        MAX(COALESCE(last_accessed_at, cached_at)) AS last_used,
                        MIN(cached_at) AS first_cached,
                        MAX(size) AS recorded_size
                 FROM book_cache
                 GROUP BY relative_path
                 ORDER BY last_used ASC, first_cached ASC, relative_path ASC",
            )?;
            let mapped = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, u64>(3)?,
                ))
            })?;
            mapped.collect::<Result<_, _>>()?
        };

        let mut blob_sizes: Vec<(String, u64)> = Vec::with_capacity(grouped.len());
        let mut total_bytes = 0u64;
        for (rel_name, _last_used, _first_cached, recorded_size) in grouped {
            let path = self.root.join(&rel_name);
            let disk_len = fs::metadata(&path)
                .ok()
                .filter(|m| m.is_file())
                .map_or(0, |m| m.len());
            let effective_len = if disk_len > 0 { disk_len } else { recorded_size };
            if disk_len > 0 {
                total_bytes = total_bytes.saturating_add(effective_len);
                blob_sizes.push((rel_name, effective_len));
            }
        }

        let mut removed_entries = 0usize;
        let mut to_unlink: HashSet<String> = HashSet::new();
        for (rel_name, size) in blob_sizes {
            if total_bytes <= max_bytes {
                break;
            }
            if pinned.contains(&rel_name) {
                continue;
            }
            removed_entries += tx.execute(
                "DELETE FROM book_cache WHERE relative_path=?1",
                [&rel_name],
            )?;
            to_unlink.insert(rel_name);
            total_bytes = total_bytes.saturating_sub(size);
        }
        let affected_source_ids = self.mark_sources_missing_for_blobs(&tx, &to_unlink)?;

        let mut removed_blobs = orphan_blobs;
        let mut freed_bytes = orphan_bytes;
        for rel_name in &to_unlink {
            if let Some(bytes) = self.unlink_blob(rel_name)? {
                removed_blobs += 1;
                freed_bytes = freed_bytes.saturating_add(bytes);
            }
        }
        tx.commit()?;

        let status = self.status(store)?;
        let exceeds_limit = status.max_bytes.is_some_and(|cap| status.total_bytes > cap);
        Ok(BookCachePruneReport {
            removed_entries,
            removed_blobs,
            freed_bytes,
            affected_source_ids,
            exceeds_limit,
            status,
        })
    }

    pub fn clear_source(
        &self,
        store: &ReaderStore,
        source_id: &str,
        protected_paths: &[PathBuf],
    ) -> Result<BookCachePruneReport, CoreError> {
        let protected = self.protected_relative_names(protected_paths);
        let tx = Transaction::new_unchecked(&store.conn, TransactionBehavior::Immediate)?;
        let row: Option<(String, Option<String>, Option<String>, bool)> = tx
            .query_row(
                "SELECT url, dav_account_id, dav_href, content_missing FROM sources WHERE source_id=?1",
                [source_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((url, dav_account_id, dav_href, already_missing)) = row else {
            return Err(CoreError::NotFound(format!("source '{source_id}'")));
        };
        let Some(rel_name) = self.relative_name_for_path(Path::new(&url)) else {
            tx.commit()?;
            let status = self.status(store)?;
            let exceeds_limit = status.max_bytes.is_some_and(|cap| status.total_bytes > cap);
            return Ok(BookCachePruneReport {
                removed_entries: 0,
                removed_blobs: 0,
                freed_bytes: 0,
                affected_source_ids: Vec::new(),
                exceeds_limit,
                status,
            });
        };
        if protected.contains(&rel_name) {
            return Err(CoreError::PreconditionFailed);
        }

        let mut bindings: Vec<(String, String)> = Vec::new();
        if let (Some(acc), Some(href)) = (dav_account_id, dav_href) {
            let trimmed = href.trim_start_matches('/');
            if !acc.trim().is_empty() && !trimmed.is_empty() {
                bindings.push((acc, trimmed.to_owned()));
            }
        }
        {
            let mut stmt = tx.prepare(
                "SELECT account_id, href FROM dav_source_aliases WHERE source_id=?1",
            )?;
            let aliases = stmt.query_map([source_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for alias in aliases {
                let (acc, href) = alias?;
                let trimmed = href.trim_start_matches('/').to_owned();
                if !acc.trim().is_empty() && !trimmed.is_empty() && !bindings.iter().any(|(a, h)| a == &acc && h == &trimmed) {
                    bindings.push((acc, trimmed));
                }
            }
        }

        let mut removed_entries = 0usize;
        for (acc, href) in &bindings {
            let shared_with_other: bool = tx.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM sources WHERE source_id<>?1 AND dav_account_id=?2 AND dav_href=?3 AND content_missing=0
                    UNION ALL
                    SELECT 1 FROM dav_source_aliases a JOIN sources s ON s.source_id=a.source_id
                    WHERE a.source_id<>?1 AND a.account_id=?2 AND a.href=?3 AND s.content_missing=0
                )",
                params![source_id, acc, href],
                |r| r.get(0),
            )?;
            if !shared_with_other {
                removed_entries += tx.execute(
                    "DELETE FROM book_cache WHERE account_id=?1 AND href=?2",
                    params![acc, href],
                )?;
            }
        }
        if bindings.is_empty() {
            let other_non_missing_uses_blob = {
                let mut stmt = tx.prepare(
                    "SELECT url FROM sources WHERE source_id<>?1 AND content_missing=0 AND url<>''",
                )?;
                let urls: Vec<String> = stmt.query_map([source_id], |r| r.get(0))?.collect::<Result<_, _>>()?;
                urls.iter().any(|u| self.relative_name_for_path(Path::new(u)).as_deref() == Some(rel_name.as_str()))
            };
            if !other_non_missing_uses_blob {
                removed_entries += tx.execute(
                    "DELETE FROM book_cache WHERE relative_path=?1",
                    [&rel_name],
                )?;
            }
        }

        let remaining_cache_refs: i64 = tx.query_row(
            "SELECT COUNT(1) FROM book_cache WHERE relative_path=?1",
            [&rel_name],
            |r| r.get(0),
        )?;
        let other_sources_using_blob = {
            let mut stmt = tx.prepare(
                "SELECT url FROM sources WHERE source_id<>?1 AND content_missing=0 AND url<>''",
            )?;
            let urls: Vec<String> = stmt.query_map([source_id], |r| r.get(0))?.collect::<Result<_, _>>()?;
            urls.iter().any(|u| self.relative_name_for_path(Path::new(u)).as_deref() == Some(rel_name.as_str()))
        };

        let (removed_blobs, freed_bytes, affected_source_ids) =
            if remaining_cache_refs == 0 && !other_sources_using_blob {
                let mut removed_set = HashSet::new();
                removed_set.insert(rel_name.clone());
                let affected = self.mark_sources_missing_for_blobs(&tx, &removed_set)?;
                match self.unlink_blob(&rel_name)? {
                    Some(bytes) => (1, bytes, affected),
                    None => (0, 0, affected),
                }
            } else {
                let mut affected = Vec::new();
                if !already_missing {
                    tx.execute(
                        "UPDATE sources SET content_missing = 1 WHERE source_id = ?1",
                        [source_id],
                    )?;
                    affected.push(source_id.to_owned());
                }
                (0, 0, affected)
            };
        tx.commit()?;

        let status = self.status(store)?;
        let exceeds_limit = status.max_bytes.is_some_and(|cap| status.total_bytes > cap);
        Ok(BookCachePruneReport {
            removed_entries,
            removed_blobs,
            freed_bytes,
            affected_source_ids,
            exceeds_limit,
            status,
        })
    }

    pub fn clear_unreferenced_bindings(
        &self,
        store: &ReaderStore,
        bindings: &[(String, String)],
        protected_paths: &[PathBuf],
    ) -> Result<BookCachePruneReport, CoreError> {
        if bindings.is_empty() {
            let status = self.status(store)?;
            let exceeds_limit = status.max_bytes.is_some_and(|cap| status.total_bytes > cap);
            return Ok(BookCachePruneReport {
                removed_entries: 0,
                removed_blobs: 0,
                freed_bytes: 0,
                affected_source_ids: Vec::new(),
                exceeds_limit,
                status,
            });
        }
        let protected = self.protected_relative_names(protected_paths);
        let tx = Transaction::new_unchecked(&store.conn, TransactionBehavior::Immediate)?;
        let mut removed_entries = 0usize;
        let mut candidate_blobs: HashSet<String> = HashSet::new();

        for (account_id, raw_href) in bindings {
            let href = raw_href.trim_start_matches('/');
            if account_id.trim().is_empty() || href.is_empty() || !safe_relative(href) {
                continue;
            }
            let still_bound: bool = tx.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM sources WHERE dav_account_id=?1 AND dav_href=?2
                    UNION ALL
                    SELECT 1 FROM dav_source_aliases WHERE account_id=?1 AND href=?2
                )",
                params![account_id, href],
                |r| r.get(0),
            )?;
            if still_bound {
                continue;
            }
            let rel_opt: Option<String> = tx
                .query_row(
                    "SELECT relative_path FROM book_cache WHERE account_id=?1 AND href=?2",
                    params![account_id, href],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(rel_name) = rel_opt else { continue; };
            if protected.contains(&rel_name) {
                continue;
            }
            removed_entries += tx.execute(
                "DELETE FROM book_cache WHERE account_id=?1 AND href=?2",
                params![account_id, href],
            )?;
            candidate_blobs.insert(rel_name);
        }

        let mut removed_blobs = 0usize;
        let mut freed_bytes = 0u64;
        if !candidate_blobs.is_empty() {
            let active_source_blobs: HashSet<String> = {
                let mut stmt = tx.prepare(
                    "SELECT url FROM sources WHERE content_missing=0 AND url<>''",
                )?;
                let urls: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
                urls.into_iter()
                    .filter_map(|u| self.relative_name_for_path(Path::new(&u)))
                    .collect()
            };
            for rel_name in &candidate_blobs {
                if protected.contains(rel_name) || active_source_blobs.contains(rel_name) {
                    continue;
                }
                let remaining_refs: i64 = tx.query_row(
                    "SELECT COUNT(1) FROM book_cache WHERE relative_path=?1",
                    [rel_name],
                    |r| r.get(0),
                )?;
                if remaining_refs == 0 {
                    if let Some(bytes) = self.unlink_blob(rel_name)? {
                        removed_blobs += 1;
                        freed_bytes = freed_bytes.saturating_add(bytes);
                    }
                }
            }
        }
        tx.commit()?;

        let status = self.status(store)?;
        let exceeds_limit = status.max_bytes.is_some_and(|cap| status.total_bytes > cap);
        Ok(BookCachePruneReport {
            removed_entries,
            removed_blobs,
            freed_bytes,
            affected_source_ids: Vec::new(),
            exceeds_limit,
            status,
        })
    }
}

