use super::{find_candidates, recover_source, BackendAdapter, RecoveryConfirmation};
use reader_core::cache::{BookCache, BookCachePruneReport, BookCacheStatus, CacheResult};
use reader_core::sync::{
    self, ConflictChoice, DirectoryShelfTagsSyncAdapter, DirectorySyncAdapter,
    DirectoryThumbnailSyncAdapter, SyncOutcome, SyncStateSummary, UpgradeMigrationOutcome,
    WebDavShelfTagsSyncAdapter, WebDavSyncAdapter, WebDavThumbnailSyncAdapter,
};
#[cfg(dev_checks)]
use reader_core::sync::{
    DebugFeedbackSyncOutcome, DirectoryDebugFeedbackAdapter, DirectoryManualChecksAdapter,
    ManualChecksSyncOutcome, WebDavDebugFeedbackAdapter, WebDavManualChecksAdapter,
};
use reader_core::webdav::WebDavClient;
#[cfg(dev_checks)]
use reader_core::{DebugFeedbackRecord, ProviderSpreadAcceptance, Stage1CheckRecord};
use reader_core::{
    local, CoreError, DavAccountInput, DavAccountPublic, DavAccountPurpose, DavConnectionStatus,
    DavEntry, LocalInspectionResponse, ReaderSettings, ReaderStore, WorkSummary,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, State};

pub(super) fn ipc_error(error: CoreError) -> String {
    format!("[{}] {error}", error.error_code())
}

pub(super) async fn run<T: Send + 'static>(
    adapter: &BackendAdapter,
    job: impl FnOnce(ReaderStore, PathBuf) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let db_path = adapter.db_path.clone();
    let data_dir = adapter.data_dir.clone();
    tokio::task::spawn_blocking(move || {
        let mut store = ReaderStore::open_existing(&db_path).map_err(ipc_error)?;
        store.set_cover_url_prefix(super::cover_asset_url_prefix());
        job(store, data_dir)
    })
    .await
    .map_err(|err| ipc_error(CoreError::Io(std::io::Error::other(err))))?
}

fn client_for_purpose(
    store: &ReaderStore,
    id: &str,
    expected: DavAccountPurpose,
) -> Result<WebDavClient, CoreError> {
    let (config, purpose) = store
        .dav_config_with_purpose(id)?
        .ok_or_else(|| CoreError::NotFound("WebDAV account".into()))?;
    if purpose != expected {
        return Err(CoreError::PreconditionFailed);
    }
    WebDavClient::new(config)
}

fn check_online(store: &ReaderStore) -> Result<(), CoreError> {
    if store.sync_offline()? {
        return Err(CoreError::Offline);
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DavBinding {
    pub account_id: String,
    pub href: String,
}

#[tauri::command]
pub async fn list_webdav_configs(
    purpose: Option<DavAccountPurpose>,
    adapter: State<'_, BackendAdapter>,
) -> Result<Vec<DavAccountPublic>, String> {
    run(&adapter, move |store, _| store.list_dav_accounts_by_purpose(purpose).map_err(ipc_error)).await
}

#[tauri::command]
pub async fn get_webdav_config(account_id: String, adapter: State<'_, BackendAdapter>) -> Result<Option<DavAccountPublic>, String> {
    run(&adapter, move |store, _| {
        Ok(store.list_dav_accounts().map_err(ipc_error)?.into_iter().find(|entry| entry.account_id == account_id))
    }).await
}

#[tauri::command]
pub async fn save_webdav_config(input: DavAccountInput, adapter: State<'_, BackendAdapter>) -> Result<DavAccountPublic, String> {
    run(&adapter, move |store, _| store.save_dav_account(input).map_err(ipc_error)).await
}

#[tauri::command]
pub async fn test_webdav_connection(account_id: String, adapter: State<'_, BackendAdapter>) -> Result<DavConnectionStatus, String> {
    run(&adapter, move |store, _| {
        check_online(&store).map_err(ipc_error)?;
        let (config, purpose) = store
            .dav_config_with_purpose(&account_id)
            .map_err(ipc_error)?
            .ok_or_else(|| ipc_error(CoreError::NotFound("WebDAV account".into())))?;
        let dav = WebDavClient::new(config).map_err(ipc_error)?;
        match purpose {
            DavAccountPurpose::Books => dav.test_connection(),
            DavAccountPurpose::Sync => dav.test_sync_connection(),
        }
        .map_err(ipc_error)
    }).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DirectoryEntry {
    #[serde(flatten)]
    remote: DavEntry,
    cached: bool,
    stale: bool,
    cached_at: Option<String>,
    #[serde(rename = "localSha256")]
    local_sha256: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DavDirectoryListing {
    account_id: String,
    href: String,
    entries: Vec<DirectoryEntry>,
    cached_at: Option<String>,
    from_cache: bool,
    collection_generation: i64,
}

#[tauri::command]
pub async fn list_webdav_directory(
    account_id: String, href: String, adapter: State<'_, BackendAdapter>,
) -> Result<DavDirectoryListing, String> {
    let cache = adapter.book_cache.clone();
    run(&adapter, move |store, _| {
        check_online(&store).map_err(ipc_error)?;
        let (config, purpose, generation) = store
            .dav_config_with_purpose_and_generation(&account_id)
            .map_err(ipc_error)?
            .ok_or_else(|| ipc_error(CoreError::NotFound("WebDAV account".into())))?;
        if purpose != DavAccountPurpose::Books {
            return Err(ipc_error(CoreError::PreconditionFailed));
        }
        let request_seq = store.next_dav_dir_cache_seq().map_err(ipc_error)?;
        let dav = WebDavClient::new(config).map_err(ipc_error)?;
        let remote_entries = dav.list_depth_one(&href).map_err(ipc_error)?;
        let json = serde_json::to_string(&remote_entries).map_err(|err| err.to_string())?;
        store.save_dav_directory_cache(&account_id, &href, &json, generation, request_seq).map_err(ipc_error)?;
        let metadata = cache.list_cached_metadata(&store, &account_id).map_err(ipc_error)?;
        let entries = remote_entries.into_iter().map(|remote| {
            let local = metadata.get(remote.href.trim_start_matches('/')).filter(|_| !remote.is_collection);
            DirectoryEntry {
                cached: local.is_some(),
                stale: local.is_some_and(|entry| entry.stale
                    || remote.etag.as_ref().is_some_and(|etag| entry.etag.as_ref() != Some(etag))
                    || remote.content_length.is_some_and(|size| size != entry.size)),
                cached_at: local.map(|entry| entry.cached_at.clone()),
                local_sha256: local.map(|entry| entry.sha256.clone()),
                remote,
            }
        }).collect();
        Ok(DavDirectoryListing { account_id, href, entries, cached_at: None, from_cache: false, collection_generation: generation })
    }).await
}

#[tauri::command]
pub async fn get_cached_webdav_directory(
    account_id: String, href: String, adapter: State<'_, BackendAdapter>,
) -> Result<Option<DavDirectoryListing>, String> {
    let cache = adapter.book_cache.clone();
    run(&adapter, move |store, _| {
        let Some((json, cached_at, generation)) = store.get_dav_directory_cache(&account_id, &href).map_err(ipc_error)? else {
            return Ok(None);
        };
        let remote: Vec<DavEntry> = serde_json::from_str(&json).map_err(|err| err.to_string())?;
        let metadata = cache.list_cached_metadata(&store, &account_id).map_err(ipc_error)?;
        let entries = remote.into_iter().map(|remote| {
            let local = metadata.get(remote.href.trim_start_matches('/')).filter(|_| !remote.is_collection);
            DirectoryEntry {
                cached: local.is_some(), stale: local.is_some_and(|entry| entry.stale
                    || remote.etag.as_ref().is_some_and(|etag| entry.etag.as_ref() != Some(etag))
                    || remote.content_length.is_some_and(|size| size != entry.size)),
                cached_at: local.map(|entry| entry.cached_at.clone()),
                local_sha256: local.map(|entry| entry.sha256.clone()),
                remote,
            }
        }).collect();
        Ok(Some(DavDirectoryListing { account_id, href, entries, cached_at: Some(cached_at), from_cache: true, collection_generation: generation }))
    }).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DavBatchImportEntry {
    href: String,
    display_name: String,
    content_length: Option<u64>,
    #[serde(default)]
    etag: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DavBatchImportResponse {
    scanned_count: usize,
    imported_count: usize,
    skipped_count: usize,
    failed: Vec<serde_json::Value>,
    works: Vec<WorkSummary>,
}

#[tauri::command]
pub async fn batch_import_webdav_records(
    account_id: String,
    dir_href: Option<String>,
    entries: Option<Vec<DavBatchImportEntry>>,
    expected_generation: Option<i64>,
    adapter: State<'_, BackendAdapter>,
) -> Result<DavBatchImportResponse, String> {
    let cache = adapter.book_cache.clone();
    run(&adapter, move |mut store, _| {
        let (config, purpose, generation) = store
            .dav_config_with_purpose_and_generation(&account_id)
            .map_err(ipc_error)?
            .ok_or_else(|| ipc_error(CoreError::NotFound("WebDAV account".into())))?;
        if purpose != DavAccountPurpose::Books {
            return Err(ipc_error(CoreError::PreconditionFailed));
        }
        if let Some(expected) = expected_generation {
            if expected != generation {
                return Err(ipc_error(CoreError::PreconditionFailed));
            }
        }
        let dav = WebDavClient::new(config).map_err(ipc_error)?;
        let candidates: Vec<DavBatchImportEntry> = if let Some(entries) = entries {
            entries
        } else {
            let href = dir_href.as_deref().unwrap_or("");
            check_online(&store).map_err(ipc_error)?;
            dav.list_depth_one(href).map_err(ipc_error)?
                .into_iter().filter(|item| !item.is_collection)
                .map(|item| DavBatchImportEntry {
                    href: item.href,
                    display_name: item.display_name,
                    content_length: item.content_length,
                    etag: item.etag,
                }).collect()
        };
        let scanned_count = candidates.len();
        let cached = cache.list_cached_metadata(&store, &account_id).map_err(ipc_error)?;
        let mut imported_count = 0;
        let mut skipped_count = 0;
        let mut failed = Vec::new();
        for entry in candidates {
            let normalized = entry.href.trim_start_matches('/');
            let already_imported = store.dav_href_is_imported(&account_id, normalized).unwrap_or(false);
            let local = (!already_imported).then(|| cached.get(normalized).filter(|item| {
                !item.stale
                    && entry.content_length.is_none_or(|len| len == item.size)
                    && entry.etag.as_deref().is_none_or(|etag| item.etag.as_deref() == Some(etag))
                    && reader_core::local::sha256_file(&item.path)
                        .is_ok_and(|(hash, size)| hash == item.sha256 && size == item.size)
            })).flatten();
            let cached_binding = local.map(|item| (item.path.to_string_lossy().into_owned(), item.sha256.clone()));
            match store.import_dav_metadata_record(
                &account_id,
                &entry.href,
                &entry.display_name,
                entry.content_length,
                cached_binding.as_ref().map(|(path, hash)| (path.as_str(), hash.as_str())),
                Some(generation),
                entry.etag.as_deref(),
            ) {
                Ok(true) => imported_count += 1,
                Ok(false) => skipped_count += 1,
                Err(error) => failed.push(serde_json::json!({ "href": entry.href, "error": ipc_error(error) })),
            }
        }
        Ok(DavBatchImportResponse { scanned_count, imported_count, skipped_count, failed, works: store.list_works().map_err(ipc_error)? })
    }).await
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CacheProgress<'a> {
    request_id: &'a str,
    account_id: &'a str,
    href: &'a str,
    received_bytes: u64,
    total_bytes: Option<u64>,
    state: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheWebDavBookResponse {
    cached: CacheResult,
    #[serde(flatten)]
    inspected: LocalInspectionResponse,
    #[serde(skip_serializing_if = "Option::is_none")]
    works: Option<Vec<WorkSummary>>,
    content_changed: bool,
    confirmation_required: bool,
    mismatch_reason: Option<String>,
    candidate_hash: Option<String>,
    source_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resolved_source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_prune: Option<BookCachePruneReport>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BookCacheMutationResponse {
    report: BookCachePruneReport,
    works: Vec<WorkSummary>,
}

fn protected_paths_for_source(
    store: &ReaderStore,
    cache: &BookCache,
    active_source_id: Option<&str>,
) -> Result<Vec<PathBuf>, CoreError> {
    let Some(source_id) = active_source_id.map(str::trim).filter(|id| !id.is_empty()) else {
        return Ok(Vec::new());
    };
    let Some(source) = store.get_source(source_id)? else {
        return Ok(Vec::new());
    };
    let path = PathBuf::from(&source.url);
    if cache.relative_name_for_path(&path).is_some() {
        Ok(vec![path])
    } else {
        Ok(Vec::new())
    }
}

#[tauri::command]
pub async fn get_book_cache_status(
    adapter: State<'_, BackendAdapter>,
) -> Result<BookCacheStatus, String> {
    let cache = adapter.book_cache.clone();
    run(&adapter, move |store, _| cache.status(&store).map_err(ipc_error)).await
}

#[tauri::command]
pub async fn set_book_cache_limit(
    max_bytes: Option<u64>,
    active_source_id: Option<String>,
    adapter: State<'_, BackendAdapter>,
) -> Result<BookCacheMutationResponse, String> {
    let cache = adapter.book_cache.clone();
    let response = run(&adapter, move |store, _| {
        store.set_book_cache_max_bytes(max_bytes).map_err(ipc_error)?;
        let protected = protected_paths_for_source(&store, &cache, active_source_id.as_deref())
            .map_err(ipc_error)?;
        let report = cache.enforce_capacity(&store, &protected).map_err(ipc_error)?;
        let works = store.list_works().map_err(ipc_error)?;
        Ok(BookCacheMutationResponse { report, works })
    })
    .await?;
    for source_id in &response.report.affected_source_ids {
        adapter.invalidate_epub_cache(source_id);
    }
    Ok(response)
}

#[tauri::command]
pub async fn clear_book_cache_entry(
    account_id: String,
    href: String,
    active_source_id: Option<String>,
    adapter: State<'_, BackendAdapter>,
) -> Result<BookCacheMutationResponse, String> {
    let cache = adapter.book_cache.clone();
    let response = run(&adapter, move |store, _| {
        let protected = protected_paths_for_source(&store, &cache, active_source_id.as_deref())
            .map_err(ipc_error)?;
        let report = cache
            .clear_entry(&store, &account_id, &href, &protected)
            .map_err(ipc_error)?;
        let works = store.list_works().map_err(ipc_error)?;
        Ok(BookCacheMutationResponse { report, works })
    })
    .await?;
    for source_id in &response.report.affected_source_ids {
        adapter.invalidate_epub_cache(source_id);
    }
    Ok(response)
}

#[tauri::command]
pub async fn clear_all_book_cache(
    active_source_id: Option<String>,
    adapter: State<'_, BackendAdapter>,
) -> Result<BookCacheMutationResponse, String> {
    let cache = adapter.book_cache.clone();
    let response = run(&adapter, move |store, _| {
        let protected = protected_paths_for_source(&store, &cache, active_source_id.as_deref())
            .map_err(ipc_error)?;
        let report = cache.clear_all(&store, &protected).map_err(ipc_error)?;
        let works = store.list_works().map_err(ipc_error)?;
        Ok(BookCacheMutationResponse { report, works })
    })
    .await?;
    for source_id in &response.report.affected_source_ids {
        adapter.invalidate_epub_cache(source_id);
    }
    Ok(response)
}

#[tauri::command]
pub async fn clear_source_cache(
    source_id: String,
    active_source_id: Option<String>,
    adapter: State<'_, BackendAdapter>,
) -> Result<BookCacheMutationResponse, String> {
    let cache = adapter.book_cache.clone();
    let response = run(&adapter, move |store, _| {
        let protected = protected_paths_for_source(&store, &cache, active_source_id.as_deref())
            .map_err(ipc_error)?;
        let report = cache
            .clear_source(&store, &source_id, &protected)
            .map_err(ipc_error)?;
        let works = store.list_works().map_err(ipc_error)?;
        Ok(BookCacheMutationResponse { report, works })
    })
    .await?;
    for sid in &response.report.affected_source_ids {
        adapter.invalidate_epub_cache(sid);
    }
    Ok(response)
}

#[tauri::command]
pub async fn delete_source(
    source_id: String,
    active_source_id: Option<String>,
    adapter: State<'_, BackendAdapter>,
) -> Result<BookCacheMutationResponse, String> {
    if active_source_id.as_deref().map(str::trim) == Some(source_id.trim()) {
        return Err(ipc_error(CoreError::PreconditionFailed));
    }
    let cache = adapter.book_cache.clone();
    let (response, deleted_ids) = run(&adapter, move |mut store, _| {
        let protected = protected_paths_for_source(&store, &cache, active_source_id.as_deref())
            .map_err(ipc_error)?;
        let outcome = store.delete_source(&source_id).map_err(ipc_error)?;
        let report = cache
            .clear_unreferenced_bindings(&store, &outcome.removed_dav_bindings, &protected)
            .map_err(ipc_error)?;
        Ok((
            BookCacheMutationResponse {
                report,
                works: outcome.works,
            },
            outcome.deleted_source_ids,
        ))
    })
    .await?;
    for sid in &deleted_ids {
        adapter.invalidate_epub_cache(sid);
    }
    Ok(response)
}

#[tauri::command]
pub async fn delete_work(
    work_id: String,
    active_source_id: Option<String>,
    adapter: State<'_, BackendAdapter>,
) -> Result<BookCacheMutationResponse, String> {
    let cache = adapter.book_cache.clone();
    let (response, deleted_ids) = run(&adapter, move |mut store, _| {
        if let Some(active_id) = active_source_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(active) = store.get_source(active_id).map_err(ipc_error)? {
                if active.work_id == work_id {
                    return Err(ipc_error(CoreError::PreconditionFailed));
                }
            }
        }
        let protected = protected_paths_for_source(&store, &cache, active_source_id.as_deref())
            .map_err(ipc_error)?;
        let outcome = store.delete_work(&work_id).map_err(ipc_error)?;
        let report = cache
            .clear_unreferenced_bindings(&store, &outcome.removed_dav_bindings, &protected)
            .map_err(ipc_error)?;
        Ok((
            BookCacheMutationResponse {
                report,
                works: outcome.works,
            },
            outcome.deleted_source_ids,
        ))
    })
    .await?;
    for sid in &deleted_ids {
        adapter.invalidate_epub_cache(sid);
    }
    Ok(response)
}

fn resolve_transfer_guards<'a>(
    bypass_transfer_validators: bool,
    expected_size: Option<u64>,
    listing_etag: Option<&'a str>,
    from_cached_listing: bool,
    source_record: Option<&'a reader_core::SourceRecord>,
    account_id: &str,
    href: &str,
) -> (Option<&'a str>, Option<u64>, Option<(u64, Option<&'a str>)>) {
    let strong_listing_etag = listing_etag.filter(|etag| reader_core::webdav::is_strong_etag(etag));
    let listing_hint = expected_size.and_then(|size| {
        if let Some(etag) = strong_listing_etag {
            Some((size, Some(etag)))
        } else if from_cached_listing || listing_etag.is_some() {
            None
        } else {
            Some((size, None))
        }
    });
    if !bypass_transfer_validators {
        // For ordinary downloads from a cached directory snapshot, drop the stale size when no
        // strong ETag pins the version. For live listings with a weak/malformed ETag, keep
        // `expected_size` as a mismatch check while leaving `completeness_hint = None` so an
        // unframed GET still requires independent completeness evidence (Content-Length or SHA-256).
        let transfer_size = if from_cached_listing && strong_listing_etag.is_none() {
            None
        } else {
            expected_size
        };
        return (strong_listing_etag, transfer_size, listing_hint);
    }
    let hint = if expected_size.is_some() {
        listing_hint
    } else {
        let normalized_href = href.trim_start_matches('/');
        source_record.and_then(|source| {
            if source.dav_account_id.as_deref() != Some(account_id)
                || source.dav_href.as_deref().map(|value| value.trim_start_matches('/')) != Some(normalized_href)
            {
                return None;
            }
            let size = source.file_size?;
            let etag = source
                .dav_etag
                .as_deref()
                .filter(|etag| reader_core::webdav::is_strong_etag(etag))?;
            Some((size, Some(etag)))
        })
    };
    (None, None, hint)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn cache_webdav_book(
    account_id: String, href: String, request_id: String, source_id: Option<String>,
    expected_etag: Option<String>, expected_size: Option<u64>, expected_sha256: Option<String>,
    force_refresh: Option<bool>, from_cached_listing: Option<bool>, confirm_changed: Option<bool>,
    expected_candidate_hash: Option<String>, expected_source_revision: Option<String>,
    app: AppHandle, adapter: State<'_, BackendAdapter>,
) -> Result<CacheWebDavBookResponse, String> {
    let progress = |state, received_bytes, total_bytes| {
        let _ = app.emit("book-cache-progress", CacheProgress {
            request_id: &request_id, account_id: &account_id, href: &href,
            received_bytes, total_bytes, state,
        });
    };
    progress("queued", 0, expected_size);
    let (worker_app, worker_request, worker_account, worker_href) =
        (app.clone(), request_id.clone(), account_id.clone(), href.clone());
    let cache = adapter.book_cache.clone();
    let result = run(&adapter, move |mut store, _| {
        let dav = client_for_purpose(&store, &worker_account, DavAccountPurpose::Books).map_err(ipc_error)?;
        let emit = |state, received_bytes, total_bytes| {
            let _ = worker_app.emit("book-cache-progress", CacheProgress {
                request_id: &worker_request, account_id: &worker_account, href: &worker_href,
                received_bytes, total_bytes, state,
            });
        };
        let confirming = source_id.is_some() && confirm_changed.unwrap_or(false);
        let source_record = source_id.as_deref().map(|id| store.get_source(id)).transpose().map_err(ipc_error)?.flatten();
        let source_is_placeholder = source_record.as_ref().is_some_and(|source| source.metadata_placeholder);
        let strong_listing_etag = expected_etag.as_deref().filter(|etag| reader_core::webdav::is_strong_etag(etag));
        // Reinspect the latest candidate on confirmation or placeholder recovery, even if an older cache exists.
        // For placeholder recovery, fetch the current remote candidate without failing transfer on stale listing validators
        // and verify both stored placeholder validators (dav_etag / file_size) and caller listing validators in recover_source
        // so remote replacements return confirmationRequired + contentChanged instead of a dead-end precondition error.
        let bypass_transfer_validators = confirming || source_is_placeholder;
        let (transfer_etag, transfer_size, completeness_hint) = resolve_transfer_guards(
            bypass_transfer_validators,
            expected_size,
            expected_etag.as_deref(),
            from_cached_listing.unwrap_or(false),
            source_record.as_ref(),
            &worker_account,
            &worker_href,
        );
        let cached = cache.ensure_cached_with_size_hint(
            &store, &dav, &worker_account, &worker_href,
            transfer_etag,
            expected_sha256.as_deref(), transfer_size,
            completeness_hint,
            confirming || source_is_placeholder || force_refresh.unwrap_or(false),
            |received, total| emit("downloading", received, total.or(expected_size)),
        ).map_err(ipc_error)?;
        emit("verifying", cached.entry.size, Some(cached.entry.size));
        let mut inspection = local::inspect_local_file(&cached.entry.path).map_err(ipc_error)?;
        if inspection.file_hash != cached.entry.sha256 {
            return Err(ipc_error(CoreError::IntegrityMismatch));
        }
        if let Some(name) = worker_href.rsplit('/').next().and_then(reader_core::webdav::decode_segment) {
            let blob_name = inspection.file_name.clone();
            let blob_stem = cached.entry.path.file_stem().and_then(|stem| stem.to_str());
            if inspection.title.as_deref() == blob_stem || inspection.title.as_deref() == Some(&blob_name) {
                inspection.title = PathBuf::from(&name).file_stem().map(|stem| stem.to_string_lossy().into_owned());
            }
            inspection.file_name = name;
        }
        let candidates = find_candidates(&inspection, &store).map_err(ipc_error)?;
        let (content_changed, preview, mut works_needed, resolved_source_id) = if let Some(id) = source_id {
            let recovery = recover_source(
                &mut store, &id, &inspection, Some((&worker_account, &cached.entry.href)),
                RecoveryConfirmation {
                    confirmed: confirm_changed.unwrap_or(false),
                    candidate_hash: expected_candidate_hash.as_deref(),
                    source_revision: expected_source_revision.as_deref(),
                    verified_fresh: !cached.entry.stale,
                    cached_etag: cached.entry.etag.as_deref(),
                    cached_size: Some(cached.entry.size),
                    expected_etag: strong_listing_etag,
                    expected_size,
                },
            )?;
            let no_preview = recovery.preview.is_none();
            (recovery.mismatch, recovery.preview, no_preview, Some(recovery.resolved_source_id))
        } else {
            (false, None, false, None)
        };
        let cache_prune = cache
            .enforce_capacity(&store, &[cached.entry.path.clone()])
            .map_err(ipc_error)?;
        if !cache_prune.affected_source_ids.is_empty() {
            works_needed = true;
        }
        let works = if works_needed {
            Some(store.list_works().map_err(ipc_error)?)
        } else {
            None
        };
        let confirmation_required = preview.is_some();
        let (mismatch_reason, source_revision) = preview.unzip();
        Ok(CacheWebDavBookResponse {
            candidate_hash: confirmation_required.then(|| inspection.file_hash.clone()),
            cached, inspected: LocalInspectionResponse { inspection, candidates }, works, content_changed,
            confirmation_required, mismatch_reason, source_revision,
            resolved_source_id: if confirmation_required { None } else { resolved_source_id },
            cache_prune: Some(cache_prune),
        })
    }).await;
    match &result {
        Ok(result) => {
            if let Some(prune) = &result.cache_prune {
                for sid in &prune.affected_source_ids {
                    adapter.invalidate_epub_cache(sid);
                }
            }
            let entry = &result.cached.entry;
            progress(if entry.stale { "stale" } else { "ready" }, entry.size, Some(entry.size));
        }
        Err(_) => progress("error", 0, expected_size),
    }
    result
}

#[tauri::command]
pub async fn get_sync_state(target_id: String, adapter: State<'_, BackendAdapter>) -> Result<SyncStateSummary, String> {
    run(&adapter, move |store, _| sync::get_sync_state(&store, &target_id).map_err(ipc_error)).await
}

#[tauri::command]
pub async fn set_sync_offline(offline: bool, target_id: Option<String>, adapter: State<'_, BackendAdapter>) -> Result<SyncStateSummary, String> {
    run(&adapter, move |store, _| {
        store.set_sync_offline(offline).map_err(ipc_error)?;
        sync::get_sync_state(&store, target_id.as_deref().unwrap_or("webdav")).map_err(ipc_error)
    }).await
}

#[tauri::command]
pub async fn set_sync_schema_version(
    schema_version: u32,
    target_id: Option<String>,
    adapter: State<'_, BackendAdapter>,
) -> Result<SyncStateSummary, String> {
    run(&adapter, move |store, _| {
        store.set_sync_schema_version(schema_version).map_err(ipc_error)?;
        sync::get_sync_state(&store, target_id.as_deref().unwrap_or("webdav")).map_err(ipc_error)
    })
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncBackend {
    Webdav,
    Directory,
}

#[cfg(dev_checks)]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DevSidecarSyncSummary {
    remote_path: String,
    revision: Option<String>,
    synced_at: String,
    uploaded: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncNowResponse {
    outcome: SyncOutcome,
    state: SyncStateSummary,
    works: Vec<WorkSummary>,
    settings: ReaderSettings,
    #[cfg(dev_checks)]
    #[serde(rename = "stage1Checks", skip_serializing_if = "Option::is_none")]
    stage1_checks: Option<Vec<Stage1CheckRecord>>,
    #[cfg(dev_checks)]
    #[serde(skip_serializing_if = "Option::is_none")]
    spread_acceptances: Option<Vec<ProviderSpreadAcceptance>>,
    #[cfg(dev_checks)]
    #[serde(skip_serializing_if = "Option::is_none")]
    debug_feedback: Option<Vec<DebugFeedbackRecord>>,
    #[cfg(dev_checks)]
    #[serde(skip_serializing_if = "Option::is_none")]
    manual_checks_sync: Option<DevSidecarSyncSummary>,
    #[cfg(dev_checks)]
    #[serde(skip_serializing_if = "Option::is_none")]
    feedback_sync: Option<DevSidecarSyncSummary>,
}

#[derive(Serialize)]
pub struct UpgradeSyncSchemaResponse {
    migration: UpgradeMigrationOutcome,
    state: SyncStateSummary,
    works: Vec<WorkSummary>,
    settings: ReaderSettings,
}

#[tauri::command]
pub async fn sync_now(
    target_id: String, backend: SyncBackend, account_id: Option<String>,
    directory_path: Option<String>, adapter: State<'_, BackendAdapter>,
) -> Result<SyncNowResponse, String> {
    run(&adapter, move |store, data_dir| {
        check_online(&store).map_err(ipc_error)?;
        let device_id = store.sync_device_id().map_err(ipc_error)?;
        #[cfg(dev_checks)]
        let mut manual_checks_sync: Option<DevSidecarSyncSummary> = None;
        #[cfg(dev_checks)]
        let mut feedback_sync: Option<DevSidecarSyncSummary> = None;
        let outcome = match backend {
            SyncBackend::Webdav => {
                let id = account_id.as_deref().ok_or_else(|| ipc_error(CoreError::NotFound("WebDAV account".into())))?;
                let (config, purpose) = store
                    .dav_config_with_purpose(id)
                    .map_err(ipc_error)?
                    .ok_or_else(|| ipc_error(CoreError::NotFound("WebDAV account".into())))?;
                if purpose != DavAccountPurpose::Sync {
                    return Err(ipc_error(CoreError::PreconditionFailed));
                }
                if let Ok(parsed) = serde_json::from_str::<Vec<serde_json::Value>>(&target_id) {
                    if parsed.first().and_then(|v| v.as_str()) == Some("webdav") {
                        let preset_str = match config.preset {
                            reader_core::DavPreset::Nextcloud => "nextcloud",
                            reader_core::DavPreset::Custom => "custom",
                        };
                        let expected_base = config.base_url.as_str();
                        let matches = parsed.len() == 6
                            && parsed[1].as_str() == Some(id)
                            && parsed[2].as_str() == Some(preset_str)
                            && parsed[3].as_str().and_then(|u| url::Url::parse(u).ok())
                                == url::Url::parse(expected_base).ok()
                            && parsed[4].as_str() == Some(config.username.as_str())
                            && parsed[5].as_str() == Some(config.sync_href.as_str());
                        if !matches {
                            return Err(ipc_error(CoreError::PreconditionFailed));
                        }
                    }
                }
                let tags_dav = WebDavClient::new(config.clone()).map_err(ipc_error)?;
                let thumb_dav = WebDavClient::new(config.clone()).map_err(ipc_error)?;
                #[cfg(dev_checks)]
                let checks_dav = WebDavClient::new(config.clone()).map_err(ipc_error)?;
                #[cfg(dev_checks)]
                let feedback_dav = WebDavClient::new(config.clone()).map_err(ipc_error)?;
                let dav = WebDavClient::new(config).map_err(ipc_error)?;
                let outcome = sync::sync_with_adapter(&store, &WebDavSyncAdapter::new(&target_id, dav), &device_id)
                    .map_err(ipc_error)?;
                if let Ok(tags_adapter) = WebDavShelfTagsSyncAdapter::new(tags_dav) {
                    if let Err(err) = sync::sync_shelf_tags_with_adapter(&store, &target_id, &tags_adapter) {
                        eprintln!("[shuyu] webdav shelf tags sync skipped: {err}");
                    }
                }
                if let Ok(thumb_adapter) = WebDavThumbnailSyncAdapter::new(thumb_dav) {
                    if let Err(err) = sync::sync_thumbnails_with_adapter(&store, &target_id, &thumb_adapter) {
                        eprintln!("[shuyu] webdav thumbnail sync skipped: {err}");
                    }
                }
                #[cfg(dev_checks)]
                {
                    if let Ok(checks_adapter) = WebDavManualChecksAdapter::new(checks_dav) {
                        match sync::sync_manual_checks_with_adapter(&store, &checks_adapter) {
                            Ok(res) => {
                                manual_checks_sync = Some(DevSidecarSyncSummary {
                                    remote_path: res.remote_path,
                                    revision: res.revision,
                                    synced_at: res.synced_at,
                                    uploaded: res.uploaded,
                                });
                            }
                            Err(err) => eprintln!("[shuyu] webdav manual checks sync skipped: {err}"),
                        }
                    }
                    if let Ok(feedback_adapter) = WebDavDebugFeedbackAdapter::new(feedback_dav) {
                        match sync::sync_debug_feedback_with_adapter(&store, &feedback_adapter) {
                            Ok(res) => {
                                feedback_sync = Some(DevSidecarSyncSummary {
                                    remote_path: res.remote_path,
                                    revision: res.revision,
                                    synced_at: res.synced_at,
                                    uploaded: res.uploaded,
                                });
                            }
                            Err(err) => eprintln!("[shuyu] webdav debug feedback sync skipped: {err}"),
                        }
                    }
                }
                Ok::<SyncOutcome, String>(outcome)
            }
            SyncBackend::Directory => {
                let directory = directory_path.filter(|path| !path.trim().is_empty())
                    .map_or_else(|| data_dir.join("sync-test-dir"), PathBuf::from);
                let outcome = sync::sync_with_adapter(&store, &DirectorySyncAdapter::new(&target_id, &directory), &device_id)
                    .map_err(ipc_error)?;
                let tags_adapter = DirectoryShelfTagsSyncAdapter::new(&directory);
                if let Err(err) = sync::sync_shelf_tags_with_adapter(&store, &target_id, &tags_adapter) {
                    eprintln!("[shuyu] directory shelf tags sync skipped: {err}");
                }
                let thumb_adapter = DirectoryThumbnailSyncAdapter::new(&directory);
                if let Err(err) = sync::sync_thumbnails_with_adapter(&store, &target_id, &thumb_adapter) {
                    eprintln!("[shuyu] directory thumbnail sync skipped: {err}");
                }
                #[cfg(dev_checks)]
                {
                    let checks_adapter = DirectoryManualChecksAdapter::new(&directory);
                    match sync::sync_manual_checks_with_adapter(&store, &checks_adapter) {
                        Ok(res) => {
                            manual_checks_sync = Some(DevSidecarSyncSummary {
                                remote_path: res.remote_path,
                                revision: res.revision,
                                synced_at: res.synced_at,
                                uploaded: res.uploaded,
                            });
                        }
                        Err(err) => eprintln!("[shuyu] directory manual checks sync skipped: {err}"),
                    }
                    let feedback_adapter = DirectoryDebugFeedbackAdapter::new(&directory);
                    match sync::sync_debug_feedback_with_adapter(&store, &feedback_adapter) {
                        Ok(res) => {
                            feedback_sync = Some(DevSidecarSyncSummary {
                                remote_path: res.remote_path,
                                revision: res.revision,
                                synced_at: res.synced_at,
                                uploaded: res.uploaded,
                            });
                        }
                        Err(err) => eprintln!("[shuyu] directory debug feedback sync skipped: {err}"),
                    }
                }
                Ok(outcome)
            }
        }?;
        Ok(SyncNowResponse {
            outcome,
            state: sync::get_sync_state(&store, &target_id).map_err(ipc_error)?,
            works: store.list_works().map_err(ipc_error)?,
            settings: store.get_reader_settings().map_err(ipc_error)?,
            #[cfg(dev_checks)]
            stage1_checks: Some(store.list_stage1_checks().map_err(ipc_error)?),
            #[cfg(dev_checks)]
            spread_acceptances: Some(store.list_provider_spread_acceptances().map_err(ipc_error)?),
            #[cfg(dev_checks)]
            debug_feedback: Some(store.list_debug_feedback().map_err(ipc_error)?),
            #[cfg(dev_checks)]
            manual_checks_sync,
            #[cfg(dev_checks)]
            feedback_sync,
        })
    }).await
}

#[tauri::command]
pub async fn upgrade_sync_schema_v2(
    target_id: String,
    backend: SyncBackend,
    account_id: Option<String>,
    directory_path: Option<String>,
    adapter: State<'_, BackendAdapter>,
) -> Result<UpgradeSyncSchemaResponse, String> {
    run(&adapter, move |store, data_dir| {
        check_online(&store).map_err(ipc_error)?;
        let device_id = store.sync_device_id().map_err(ipc_error)?;
        let migration = match backend {
            SyncBackend::Webdav => {
                let id = account_id
                    .as_deref()
                    .ok_or_else(|| ipc_error(CoreError::NotFound("WebDAV account".into())))?;
                let dav = client_for_purpose(&store, id, DavAccountPurpose::Sync).map_err(ipc_error)?;
                sync::upgrade_sync_schema_v2(&store, &WebDavSyncAdapter::new(&target_id, dav), &device_id)
                    .map_err(ipc_error)?
            }
            SyncBackend::Directory => {
                let directory = directory_path
                    .filter(|path| !path.trim().is_empty())
                    .map_or_else(|| data_dir.join("sync-test-dir"), PathBuf::from);
                sync::upgrade_sync_schema_v2(
                    &store,
                    &DirectorySyncAdapter::new(&target_id, &directory),
                    &device_id,
                )
                .map_err(ipc_error)?
            }
        };
        Ok(UpgradeSyncSchemaResponse {
            migration,
            state: sync::get_sync_state(&store, &target_id).map_err(ipc_error)?,
            works: store.list_works().map_err(ipc_error)?,
            settings: store.get_reader_settings().map_err(ipc_error)?,
        })
    })
    .await
}

#[cfg(dev_checks)]
#[tauri::command]
pub async fn sync_manual_checks(
    backend: SyncBackend,
    account_id: Option<String>,
    directory_path: Option<String>,
    adapter: State<'_, BackendAdapter>,
) -> Result<ManualChecksSyncOutcome, String> {
    run(&adapter, move |store, data_dir| {
        check_online(&store).map_err(ipc_error)?;
        match backend {
            SyncBackend::Webdav => {
                let id = account_id
                    .as_deref()
                    .ok_or_else(|| ipc_error(CoreError::NotFound("WebDAV account".into())))?;
                let dav = client_for_purpose(&store, id, DavAccountPurpose::Sync).map_err(ipc_error)?;
                let checks_adapter = WebDavManualChecksAdapter::new(dav).map_err(ipc_error)?;
                sync::sync_manual_checks_with_adapter(&store, &checks_adapter)
            }
            SyncBackend::Directory => {
                let directory = directory_path
                    .filter(|path| !path.trim().is_empty())
                    .map_or_else(|| data_dir.join("sync-test-dir"), PathBuf::from);
                let checks_adapter = DirectoryManualChecksAdapter::new(directory);
                sync::sync_manual_checks_with_adapter(&store, &checks_adapter)
            }
        }
        .map_err(ipc_error)
    })
    .await
}

#[cfg(dev_checks)]
#[tauri::command]
pub async fn add_debug_feedback(
    text: String,
    id: Option<String>,
    adapter: State<'_, BackendAdapter>,
) -> Result<Vec<DebugFeedbackRecord>, String> {
    run(&adapter, move |store, _| {
        store.add_debug_feedback(&text, id.as_deref()).map_err(ipc_error)
    })
    .await
}

#[cfg(dev_checks)]
#[tauri::command]
pub async fn remove_debug_feedback(
    id: String,
    adapter: State<'_, BackendAdapter>,
) -> Result<Vec<DebugFeedbackRecord>, String> {
    run(&adapter, move |store, _| {
        store.remove_debug_feedback(&id).map_err(ipc_error)
    })
    .await
}

#[cfg(dev_checks)]
#[tauri::command]
pub async fn clear_debug_feedback(
    ids: Option<Vec<String>>,
    adapter: State<'_, BackendAdapter>,
) -> Result<Vec<DebugFeedbackRecord>, String> {
    run(&adapter, move |store, _| {
        store.clear_debug_feedback(ids.as_deref()).map_err(ipc_error)
    })
    .await
}

#[cfg(dev_checks)]
#[tauri::command]
pub async fn sync_debug_feedback(
    backend: SyncBackend,
    account_id: Option<String>,
    directory_path: Option<String>,
    adapter: State<'_, BackendAdapter>,
) -> Result<DebugFeedbackSyncOutcome, String> {
    run(&adapter, move |store, data_dir| {
        check_online(&store).map_err(ipc_error)?;
        match backend {
            SyncBackend::Webdav => {
                let id = account_id
                    .as_deref()
                    .ok_or_else(|| ipc_error(CoreError::NotFound("WebDAV account".into())))?;
                let dav = client_for_purpose(&store, id, DavAccountPurpose::Sync).map_err(ipc_error)?;
                let feedback_adapter = WebDavDebugFeedbackAdapter::new(dav).map_err(ipc_error)?;
                sync::sync_debug_feedback_with_adapter(&store, &feedback_adapter)
            }
            SyncBackend::Directory => {
                let directory = directory_path
                    .filter(|path| !path.trim().is_empty())
                    .map_or_else(|| data_dir.join("sync-test-dir"), PathBuf::from);
                let feedback_adapter = DirectoryDebugFeedbackAdapter::new(directory);
                sync::sync_debug_feedback_with_adapter(&store, &feedback_adapter)
            }
        }
        .map_err(ipc_error)
    })
    .await
}

#[derive(Serialize)]
pub struct ResolveConflictResponse {
    state: SyncStateSummary,
    works: Vec<WorkSummary>,
    settings: ReaderSettings,
    refreshed: bool,
}

#[tauri::command]
pub async fn resolve_sync_conflict(
    target_id: String, conflict_id: String, revision: String, choice: ConflictChoice,
    adapter: State<'_, BackendAdapter>,
) -> Result<ResolveConflictResponse, String> {
    run(&adapter, move |store, _| {
        let refreshed = match sync::resolve_sync_conflict(&store, &target_id, &conflict_id, &revision, choice) {
            Ok(_) => false,
            Err(CoreError::ConflictRevisionMismatch) => true,
            Err(error) => return Err(ipc_error(error)),
        };
        Ok(ResolveConflictResponse {
            state: sync::get_sync_state(&store, &target_id).map_err(ipc_error)?,
            works: store.list_works().map_err(ipc_error)?,
            settings: store.get_reader_settings().map_err(ipc_error)?,
            refreshed,
        })
    }).await
}

#[cfg(test)]
mod tests {
    use super::resolve_transfer_guards;
    use reader_core::{PageTurnDirection, ReadingDirection, SourceRecord};

    fn sample_placeholder(account_id: &str, href: &str, size: Option<u64>, etag: Option<&str>) -> SourceRecord {
        SourceRecord {
            source_id: "src-1".into(),
            edition_id: "ed-1".into(),
            work_id: "w-1".into(),
            provider_id: "local-txt".into(),
            identity_key: format!("webdav:{account_id}:{href}"),
            title: "Book".into(),
            author: String::new(),
            url: String::new(),
            language: None,
            file_hash: None,
            file_size: size,
            edition_label: None,
            detected_direction: None,
            direction_pref: ReadingDirection::Auto,
            page_turn_direction: PageTurnDirection::Auto,
            dav_account_id: Some(account_id.into()),
            dav_href: Some(href.into()),
            dav_etag: etag.map(str::to_owned),
            dav_aliases: Vec::new(),
            content_missing: true,
            metadata_placeholder: true,
            position: None,
        }
    }

    #[test]
    fn transfer_guards_protect_cached_snapshots_ordinary_downloads_and_cross_account_recovery() {
        let placeholder = sample_placeholder("acct-a", "novels/book.txt", Some(4096), Some("\"v1\""));
        // Ordinary download (no sourceId) from cached snapshot drops expected_size when strong ETag is absent.
        assert_eq!(
            resolve_transfer_guards(false, Some(4096), None, true, None, "acct-a", "novels/book.txt"),
            (None, None, None),
        );
        assert_eq!(
            resolve_transfer_guards(false, Some(4096), Some("\"v1\""), true, None, "acct-a", "novels/book.txt"),
            (Some("\"v1\""), Some(4096), Some((4096, Some("\"v1\"")))),
        );
        // Ordinary download from live listing:
        // - ETag-less server carries both expected_size and an ETag-less completeness hint.
        // - Weak/malformed listing ETag keeps expected_size for mismatch checks but drops the
        //   unframed completeness hint so a truncated unframed GET cannot be cached as complete.
        assert_eq!(
            resolve_transfer_guards(false, Some(8192), None, false, None, "acct-a", "novels/book.txt"),
            (None, Some(8192), Some((8192, None))),
        );
        assert_eq!(
            resolve_transfer_guards(false, Some(4096), Some("W/\"v1\""), false, None, "acct-a", "novels/book.txt"),
            (None, Some(4096), None),
        );
        assert_eq!(
            resolve_transfer_guards(false, Some(4096), Some(" "), false, None, "acct-a", "novels/book.txt"),
            (None, Some(4096), None),
        );
        assert_eq!(
            resolve_transfer_guards(false, Some(4096), Some("\"v1\""), false, None, "acct-a", "novels/book.txt"),
            (Some("\"v1\""), Some(4096), Some((4096, Some("\"v1\"")))),
        );
        // Placeholder live listing size carries its strong ETag when present so an unframed
        // truncated replacement with a different ETag cannot pass completeness validation.
        assert_eq!(
            resolve_transfer_guards(true, Some(4096), Some("\"v1\""), false, Some(&placeholder), "acct-a", "novels/book.txt"),
            (None, None, Some((4096, Some("\"v1\"")))),
        );
        // Live listing with a weak ETag drops the unframed size hint rather than trusting it across versions.
        assert_eq!(
            resolve_transfer_guards(true, Some(4096), Some("W/\"v1\""), false, Some(&placeholder), "acct-a", "novels/book.txt"),
            (None, None, None),
        );
        // Live listing from an ETag-less server passes None (accepted only if GET also carries no ETag).
        assert_eq!(
            resolve_transfer_guards(true, Some(8192), None, false, Some(&placeholder), "acct-a", "novels/book.txt"),
            (None, None, Some((8192, None))),
        );
        // Placeholder cached directory snapshot size requires a strong ETag.
        assert_eq!(
            resolve_transfer_guards(true, Some(4096), None, true, Some(&placeholder), "acct-a", "novels/book.txt"),
            (None, None, None),
        );
        assert_eq!(
            resolve_transfer_guards(true, Some(4096), Some("\"v1\""), true, Some(&placeholder), "acct-a", "novels/book.txt"),
            (None, None, Some((4096, Some("\"v1\"")))),
        );
        // Bookshelf/recovery fallback requires matching account AND normalized href plus strong ETag.
        assert_eq!(
            resolve_transfer_guards(true, None, None, false, Some(&placeholder), "acct-a", "/novels/book.txt"),
            (None, None, Some((4096, Some("\"v1\"")))),
        );
        assert_eq!(
            resolve_transfer_guards(true, None, None, false, Some(&placeholder), "acct-b", "novels/book.txt"),
            (None, None, None),
        );
        assert_eq!(
            resolve_transfer_guards(true, None, None, false, Some(&placeholder), "acct-a", "novels/other.txt"),
            (None, None, None),
        );
    }
}
