pub(crate) mod stage3;

use crate::external_webview;
use reader_core::types::ShelfTagScope;
use reader_core::{
    cache::BookCache, local, rules, scripts, BootstrapState, CandidateMatch, EpubChapterPayload,
    EpubManifestPayload, ExportedSiteProfile, ProfileValidationResult,
    LocalBookOpenResult, LocalFormat, LocalInspectionResponse, PageTurnDirection, ProbeResult,
    ReaderSettings, ReaderStore, ReadingDirection, RestoreMethod, RestoreOutcome, SiteProfileSummary,
    SourcePosition, UpdateCheckResult, UpsertSourceInput, WorkStatus, WorkSummary,
};
#[cfg(dev_checks)]
use reader_core::{
    CheckStatus, ProviderSpreadAcceptance, SpreadMode, Stage1Capability, Stage1CheckRecord,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use tauri::{AppHandle, State};

#[derive(Clone)]
pub struct CachedEpubEntry {
    pub path: PathBuf,
    pub file_len: u64,
    pub mtime_nanos: u128,
    pub cache_tag: String,
    pub manifest: Arc<EpubManifestPayload>,
}

fn file_fingerprint(path: &Path) -> Option<(u64, u128)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((meta.len(), mtime_nanos))
}

fn make_cache_tag(file_hash: Option<&str>, file_len: u64, mtime_nanos: u128) -> String {
    let hash_part = file_hash
        .map(|h| h.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect::<String>())
        .filter(|s| !s.is_empty());
    match hash_part {
        Some(h) => format!("{h}-{file_len:x}-{mtime_nanos:x}"),
        None => format!("{file_len:x}-{mtime_nanos:x}"),
    }
}

pub fn epub_asset_url_prefix(source_id: &str, cache_tag: &str) -> String {
    #[cfg(any(target_os = "windows", target_os = "android"))]
    {
        format!("http://epub.localhost/{source_id}/{cache_tag}")
    }
    #[cfg(not(any(target_os = "windows", target_os = "android")))]
    {
        format!("epub://localhost/{source_id}/{cache_tag}")
    }
}

pub fn cover_asset_url_prefix() -> String {
    #[cfg(any(target_os = "windows", target_os = "android"))]
    {
        "http://cover.localhost".to_string()
    }
    #[cfg(not(any(target_os = "windows", target_os = "android")))]
    {
        "cover://localhost".to_string()
    }
}

#[derive(Default)]
pub struct EpubRuntimeCache {
    pub entries: HashMap<String, CachedEpubEntry>,
    pub generations: HashMap<String, u64>,
}

impl EpubRuntimeCache {
    pub fn current_generation(&self, source_id: &str) -> u64 {
        self.generations.get(source_id).copied().unwrap_or(0)
    }

    pub fn invalidate(&mut self, source_id: &str) {
        self.entries.remove(source_id);
        let gen = self.generations.entry(source_id.to_string()).or_insert(0);
        *gen = gen.wrapping_add(1);
    }

    pub fn insert_if_generation(
        &mut self,
        source_id: String,
        expected_gen: u64,
        entry: CachedEpubEntry,
    ) -> bool {
        if self.current_generation(&source_id) != expected_gen {
            return false;
        }
        if self.entries.len() >= 4 && !self.entries.contains_key(&source_id) {
            self.entries.clear();
        }
        self.entries.insert(source_id, entry);
        true
    }
}

pub struct BackendAdapter {
    pub store: Mutex<ReaderStore>,
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub book_cache: Arc<BookCache>,
    pub epub_cache: Arc<Mutex<EpubRuntimeCache>>,
    pub portable: bool,
}

impl BackendAdapter {
    pub fn new(
        mut store: ReaderStore, data_dir: PathBuf, db_path: PathBuf, book_cache: BookCache, portable: bool,
    ) -> Self {
        store.set_cover_url_prefix(cover_asset_url_prefix());
        Self {
            store: Mutex::new(store),
            data_dir,
            db_path,
            book_cache: Arc::new(book_cache),
            epub_cache: Arc::new(Mutex::new(EpubRuntimeCache::default())),
            portable,
        }
    }

    pub fn cache_epub_manifest(
        &self,
        source_id: &str,
        path: &Path,
        file_hash: Option<&str>,
        manifest: EpubManifestPayload,
    ) {
        let Some((file_len, mtime_nanos)) = file_fingerprint(path) else {
            return;
        };
        let cache_tag = make_cache_tag(file_hash, file_len, mtime_nanos);
        if let Ok(mut guard) = self.epub_cache.lock() {
            guard.invalidate(source_id);
            let gen = guard.current_generation(source_id);
            guard.insert_if_generation(
                source_id.to_string(),
                gen,
                CachedEpubEntry {
                    path: path.to_path_buf(),
                    file_len,
                    mtime_nanos,
                    cache_tag,
                    manifest: Arc::new(manifest),
                },
            );
        }
    }

    pub fn invalidate_epub_cache(&self, source_id: &str) {
        if let Ok(mut guard) = self.epub_cache.lock() {
            guard.invalidate(source_id);
        }
    }

    pub fn resolve_epub_source_for_protocol(
        &self,
        source_id: &str,
        requested_tag: &str,
    ) -> Result<PathBuf, String> {
        if let Ok(guard) = self.epub_cache.lock() {
            if let Some(entry) = guard.entries.get(source_id) {
                if entry.cache_tag == requested_tag
                    && file_fingerprint(&entry.path) == Some((entry.file_len, entry.mtime_nanos))
                {
                    return Ok(entry.path.clone());
                }
            }
        }
        let store = self.store.lock().map_err(|e| e.to_string())?;
        let source = store
            .get_source(source_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("Source '{source_id}' not found"))?;
        if !source.provider_id.starts_with("local-") {
            return Err("只允許存取本機電子書資源".to_string());
        }
        let path = PathBuf::from(&source.url);
        let Some((file_len, mtime_nanos)) = file_fingerprint(&path) else {
            return Err("EPUB 檔案不存在".to_string());
        };
        let expected_tag = make_cache_tag(source.file_hash.as_deref(), file_len, mtime_nanos);
        let fallback_tag = make_cache_tag(None, file_len, mtime_nanos);
        if requested_tag != expected_tag && requested_tag != fallback_tag {
            return Err("EPUB 資源版本已過期".to_string());
        }
        Ok(path)
    }
}

#[tauri::command]
pub fn get_bootstrap_state(adapter: State<'_, BackendAdapter>) -> Result<BootstrapState, String> {
    let store = adapter.store.lock().map_err(|e| e.to_string())?;
    let mut state = store
        .get_bootstrap_state(
            std::env::consts::OS,
            std::env::consts::ARCH,
            adapter.portable,
            &adapter.data_dir,
        )
        .map_err(|e| e.to_string())?;
    state.app_version = env!("CARGO_PKG_VERSION").to_string();
    #[cfg(not(dev_checks))]
    {
        state.stage1_checks.clear();
        state.spread_acceptances.clear();
    }
    Ok(state)
}

#[tauri::command]
pub fn save_reader_settings(
    settings: ReaderSettings,
    adapter: State<'_, BackendAdapter>,
) -> Result<BootstrapState, String> {
    let store = adapter.store.lock().map_err(|e| e.to_string())?;
    store.save_reader_settings(settings).map_err(|e| e.to_string())?;
    let mut state = store.get_bootstrap_state(
        std::env::consts::OS,
        std::env::consts::ARCH,
        adapter.portable,
        &adapter.data_dir,
    ).map_err(|e| e.to_string())?;
    state.app_version = env!("CARGO_PKG_VERSION").to_string();
    #[cfg(not(dev_checks))]
    {
        state.stage1_checks.clear();
        state.spread_acceptances.clear();
    }
    Ok(state)
}

#[tauri::command]
pub fn save_work_cover(
    work_id: String,
    cover_data_url: String,
    adapter: State<'_, BackendAdapter>,
) -> Result<Vec<WorkSummary>, String> {
    let store = adapter.store.lock().map_err(|e| e.to_string())?;
    store.save_work_cover(&work_id, &cover_data_url).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn save_site_profile(
    profile_json: String,
    adapter: State<'_, BackendAdapter>,
) -> Result<SiteProfileSummary, String> {
    let store = adapter.store.lock().map_err(|e| e.to_string())?;
    store
        .save_site_profile(&profile_json)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn validate_site_profile(profile_json: String) -> ProfileValidationResult {
    rules::validate_site_profile(&profile_json)
}

#[tauri::command]
pub fn export_site_profile(
    profile_id: String,
    adapter: State<'_, BackendAdapter>,
) -> Result<ExportedSiteProfile, String> {
    let store = adapter.store.lock().map_err(|e| e.to_string())?;
    store.export_site_profile(&profile_id).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn test_live_site_profile(
    app: AppHandle,
    profile_json: String,
) -> Result<ProbeResult, String> {
    rules::parse_site_profile(&profile_json).map_err(|e| e.to_string())?;
    let (url, html) = external_webview::snapshot_html(&app).await?;
    rules::evaluate_html(&profile_json, &url, &html).map_err(|e| e.to_string())
}

#[cfg(dev_checks)]
#[tauri::command]
pub fn set_provider_spread_acceptance(
    provider_id: String, platform: String, mode: SpreadMode, accepted: bool,
    adapter: State<'_, BackendAdapter>,
) -> Result<Vec<ProviderSpreadAcceptance>, String> {
    let store = adapter.store.lock().map_err(|e| e.to_string())?;
    store.set_provider_spread_acceptance(&provider_id, &platform, mode, accepted)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn test_site_profile(
    profile_json: String,
    url: String,
    html: String,
) -> Result<ProbeResult, String> {
    rules::evaluate_html(&profile_json, &url, &html).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn open_external_reader(
    app: AppHandle,
    provider_id: String,
    url: String,
    header_height_logical: Option<f64>,
) -> Result<serde_json::Value, String> {
    let active_url = external_webview::open(
        &app,
        &provider_id,
        &url,
        header_height_logical.unwrap_or(48.0),
    )
    .await?;
    Ok(serde_json::json!({ "activeUrl": active_url }))
}

#[tauri::command]
pub async fn set_external_reader_visible(
    app: AppHandle,
    visible: bool,
    header_height_logical: Option<f64>,
) -> Result<(), String> {
    external_webview::set_visible(&app, visible, header_height_logical.unwrap_or(48.0)).await
}

#[tauri::command]
pub async fn close_external_reader(app: AppHandle) -> Result<(), String> {
    external_webview::close(&app).await
}

#[tauri::command]
pub async fn probe_external_page(
    app: AppHandle,
    provider_id: String,
    adapter: State<'_, BackendAdapter>,
) -> Result<ProbeResult, String> {
    let profile_json = {
        let store = adapter.store.lock().map_err(|e| e.to_string())?;
        store
            .get_profile(&provider_id)
            .map_err(|e| e.to_string())?
            .map(|p| p.raw_json)
    };
    let script = scripts::build_probe_js(profile_json.as_deref(), &provider_id);
    let raw = external_webview::eval_js_with_result(&app, &script, Duration::from_secs(15)).await?;
    scripts::parse_probe_result(&raw).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn upsert_source_and_position(
    input: UpsertSourceInput,
    dav_binding: Option<stage3::DavBinding>,
    adapter: State<'_, BackendAdapter>,
) -> Result<Vec<WorkSummary>, String> {
    let mut store = adapter.store.lock().map_err(|e| e.to_string())?;
    let binding = dav_binding.as_ref().map(|binding| (binding.account_id.as_str(), binding.href.as_str()));
    store
        .upsert_source_with_dav_binding(input, binding)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn restore_external_position(
    app: AppHandle,
    source_id: String,
    adapter: State<'_, BackendAdapter>,
) -> Result<RestoreOutcome, String> {
    let source = {
        let store = adapter.store.lock().map_err(|e| e.to_string())?;
        store
            .get_source(&source_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("Source '{source_id}' not found"))?
    };

    let target_url = source
        .position
        .as_ref()
        .and_then(|pos| pos.url.clone())
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| source.url.clone());

    let current_url = external_webview::current_url(&app).await;
    let url_changed = current_url.as_deref() != Some(target_url.as_str());
    if url_changed {
        external_webview::open(&app, &source.provider_id, &target_url, 48.0).await?;
    }

    let Some(position) = source.position else {
        return Ok(RestoreOutcome {
            restored: true,
            method: RestoreMethod::UrlOnly,
            target_url,
            detail: "Opened source URL (no saved position yet).".into(),
            verified_snippet: false,
            kindle_location: None,
        });
    };

    if url_changed {
        let target = url::Url::parse(&target_url).map_err(|error| error.to_string())?;
        let previous = current_url.as_deref().and_then(|u| url::Url::parse(u).ok());
        let same_page_url = |a: &url::Url, b: &url::Url| {
            a.scheme() == b.scheme()
                && a.host_str() == b.host_str()
                && a.port_or_known_default() == b.port_or_known_default()
                && a.path() == b.path()
                && a.query() == b.query()
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
        let started_at = tokio::time::Instant::now();
        // Wait for the renderer document itself to commit the target URL; on Android,
        // WebView.getUrl() can reflect the requested URL before the old JS context unloads.
        let ready_probe = r#"(() => ({ href: String((window.location && window.location.href) || ""), readyState: String(document.readyState || "") }))()"#;
        while tokio::time::Instant::now() < deadline {
            if let Ok(raw) =
                external_webview::eval_js_with_result(&app, ready_probe, Duration::from_secs(2)).await
            {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                    let href = val.get("href").and_then(|v| v.as_str()).unwrap_or("");
                    let ready_state = val.get("readyState").and_then(|v| v.as_str()).unwrap_or("");
                    if let Ok(parsed) = url::Url::parse(href) {
                        if same_page_url(&parsed, &target) && ready_state != "loading" {
                            break;
                        }
                        let is_previous =
                            previous.as_ref().is_some_and(|prev| same_page_url(&parsed, prev));
                        let is_blank = parsed.scheme().eq_ignore_ascii_case("about");
                        if !is_previous
                            && !is_blank
                            && ready_state == "complete"
                            && started_at.elapsed() >= Duration::from_millis(1200)
                        {
                            break;
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        // A committed URL can precede the DOM hydration for the new chapter.
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let script = scripts::build_restore_js(&source.provider_id, &position);
    let result = external_webview::eval_js_with_result(&app, &script, Duration::from_secs(12))
        .await.and_then(|raw| scripts::parse_restore_outcome(&raw).map_err(|e| e.to_string()));
    match result {
        Ok(outcome) => Ok(outcome),
        Err(err) => Ok(RestoreOutcome {
            restored: false,
            method: if position.kindle_location.is_some() {
                RestoreMethod::ManualPrompt
            } else {
                RestoreMethod::UrlOnly
            },
            target_url,
            detail: format!("Opened URL; restore could not be verified: {err}"),
            verified_snippet: false,
            kindle_location: position.kindle_location,
        }),
    }
}

#[tauri::command]
pub fn update_work_details(
    work_id: String,
    title: String,
    author: String,
    series_name: String,
    volume_number: String,
    status: Option<WorkStatus>,
    adapter: State<'_, BackendAdapter>,
) -> Result<Vec<WorkSummary>, String> {
    let store = adapter.store.lock().map_err(|e| e.to_string())?;
    store
        .update_work_details(&work_id, &title, &author, &series_name, &volume_number, status)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_shelf_tags(
    work_id: String,
    scope: ShelfTagScope,
    tags: Vec<String>,
    adapter: State<'_, BackendAdapter>,
) -> Result<Vec<WorkSummary>, String> {
    let mut store = adapter.store.lock().map_err(|e| e.to_string())?;
    store.set_shelf_tags(&work_id, scope, &tags).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn rename_series(
    series_id: String,
    name: String,
    adapter: State<'_, BackendAdapter>,
) -> Result<Vec<WorkSummary>, String> {
    let store = adapter.store.lock().map_err(|e| e.to_string())?;
    store.rename_series(&series_id, &name).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_work_status(
    work_id: String,
    status: WorkStatus,
    adapter: State<'_, BackendAdapter>,
) -> Result<Vec<WorkSummary>, String> {
    let store = adapter.store.lock().map_err(|e| e.to_string())?;
    store
        .set_work_status(&work_id, status)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn detach_source(
    source_id: String,
    adapter: State<'_, BackendAdapter>,
) -> Result<Vec<WorkSummary>, String> {
    adapter.invalidate_epub_cache(&source_id);
    let mut store = adapter.store.lock().map_err(|e| e.to_string())?;
    store.detach_source(&source_id).map_err(|e| e.to_string())
}

#[cfg(dev_checks)]
#[tauri::command]
pub fn save_stage1_check(
    platform: String,
    provider_id: String,
    capability: Stage1Capability,
    status: CheckStatus,
    notes: String,
    adapter: State<'_, BackendAdapter>,
) -> Result<Vec<Stage1CheckRecord>, String> {
    let store = adapter.store.lock().map_err(|e| e.to_string())?;
    store
        .save_stage1_check(&platform, &provider_id, capability, status, &notes)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn pick_local_book_file() -> Result<Option<String>, String> {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let picked = rfd::AsyncFileDialog::new()
            .add_filter("電子書 (EPUB, PDF, TXT)", &["epub", "pdf", "txt"])
            .pick_file()
            .await;
        Ok(picked.map(|handle| handle.path().to_string_lossy().into_owned()))
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        Ok(None)
    }
}

#[tauri::command]
pub fn import_local_file_bytes(
    file_name: String,
    bytes: Vec<u8>,
    adapter: State<'_, BackendAdapter>,
) -> Result<LocalInspectionResponse, String> {
    let ext = Path::new(&file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "epub" | "pdf" | "txt") {
        return Err(format!("不支援 .{ext} 格式（僅支援 .epub / .pdf / .txt）"));
    }

    let hash = local::sha256_bytes(&bytes);

    let import_dir = adapter.data_dir.join("imported-books");
    std::fs::create_dir_all(&import_dir).map_err(|e| e.to_string())?;
    let dest_path = import_dir.join(format!("{hash}.{ext}"));
    if !dest_path.exists() {
        let tmp_path = import_dir.join(format!("{hash}.{ext}.part"));
        std::fs::write(&tmp_path, &bytes).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp_path, &dest_path).map_err(|e| e.to_string())?;
    }

    let mut resp = inspect_local_file_inner(&dest_path, &adapter)?;
    if let Some(display_name) = Path::new(&file_name)
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        resp.inspection.file_name = display_name.to_string();
    }
    Ok(resp)
}

#[tauri::command]
pub fn inspect_local_file(
    path: String,
    display_name: Option<String>,
    adapter: State<'_, BackendAdapter>,
) -> Result<LocalInspectionResponse, String> {
    let target = Path::new(path.trim());
    if !target.exists() {
        return Err(format!("找不到檔案：{}", target.display()));
    }
    let mut resp = inspect_local_file_inner(target, &adapter)?;
    if let Some(clean_name) = display_name
        .as_deref()
        .and_then(|n| Path::new(n).file_name())
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        resp.inspection.file_name = clean_name.to_string();
    }
    Ok(resp)
}

fn inspect_local_file_inner(
    path: &Path,
    adapter: &State<'_, BackendAdapter>,
) -> Result<LocalInspectionResponse, String> {
    let inspection = local::inspect_local_file(path).map_err(stage3::ipc_error)?;
    let store = adapter.store.lock().map_err(|e| e.to_string())?;
    let candidates = find_candidates(&inspection, &store).map_err(stage3::ipc_error)?;
    Ok(LocalInspectionResponse { inspection, candidates })
}

fn find_candidates(
    inspection: &reader_core::LocalFileInspection,
    store: &ReaderStore,
) -> Result<Vec<CandidateMatch>, reader_core::CoreError> {
    store
        .find_local_candidates(
            &inspection.provider_id,
            Some(&inspection.file_hash),
            inspection.identity_key.as_deref(),
            inspection.title.as_deref(),
            inspection.author.as_deref(),
            inspection.edition_label.as_deref(),
        )
}

#[tauri::command]
pub fn match_local_candidates(
    provider_id: String,
    file_hash: Option<String>,
    identity_key: Option<String>,
    title: Option<String>,
    author: Option<String>,
    edition_label: Option<String>,
    adapter: State<'_, BackendAdapter>,
) -> Result<Vec<CandidateMatch>, String> {
    let store = adapter.store.lock().map_err(|e| e.to_string())?;
    store
        .find_local_candidates(
            &provider_id,
            file_hash.as_deref(),
            identity_key.as_deref(),
            title.as_deref(),
            author.as_deref(),
            edition_label.as_deref(),
        )
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn open_local_book(
    source_id: String,
    adapter: State<'_, BackendAdapter>,
) -> Result<LocalBookOpenResult, String> {
    let mut store = adapter.store.lock().map_err(|e| e.to_string())?;
    let res = open_local_book_inner(&mut store, &source_id, None)?;
    if !res.file_missing {
        let _ = adapter.book_cache.touch_accessed_by_path(&store, Path::new(&res.source.url));
    }
    drop(store);
    if let Some(manifest) = res.epub.clone() {
        adapter.cache_epub_manifest(
            &res.source.source_id,
            Path::new(&res.source.url),
            res.current_hash.as_deref().or(res.source.file_hash.as_deref()),
            manifest,
        );
    }
    Ok(res)
}

#[tauri::command]
pub async fn relink_local_source_file(
    source_id: String,
    new_path: String,
    confirm_changed: Option<bool>,
    expected_candidate_hash: Option<String>,
    expected_source_revision: Option<String>,
    adapter: State<'_, BackendAdapter>,
) -> Result<LocalBookOpenResult, String> {
    let sid_for_cache = source_id.clone();
    let cache = adapter.book_cache.clone();
    let res = stage3::run(&adapter, move |mut store, _| {
        let confirmation = RecoveryConfirmation {
            confirmed: confirm_changed.unwrap_or(false),
            candidate_hash: expected_candidate_hash.as_deref(),
            source_revision: expected_source_revision.as_deref(),
            verified_fresh: true,
            cached_etag: None,
            cached_size: None,
            expected_etag: None,
            expected_size: None,
        };
        let opened = relink_local_source(&mut store, &source_id, &new_path, confirmation)?;
        if !opened.file_missing {
            let _ = cache.touch_accessed_by_path(&store, Path::new(&opened.source.url));
        }
        Ok(opened)
    })
    .await?;
    adapter.invalidate_epub_cache(&sid_for_cache);
    if let Some(manifest) = res.epub.clone() {
        adapter.cache_epub_manifest(
            &res.source.source_id,
            Path::new(&res.source.url),
            res.current_hash.as_deref().or(res.source.file_hash.as_deref()),
            manifest,
        );
    }
    Ok(res)
}

struct RecoveryConfirmation<'a> {
    confirmed: bool,
    candidate_hash: Option<&'a str>,
    source_revision: Option<&'a str>,
    verified_fresh: bool,
    cached_etag: Option<&'a str>,
    cached_size: Option<u64>,
    expected_etag: Option<&'a str>,
    expected_size: Option<u64>,
}

struct SourceRecovery {
    source: reader_core::SourceRecord,
    resolved_source_id: String,
    mismatch: bool,
    preview: Option<(String, String)>,
}

fn placeholder_validators_mismatch(
    source: &reader_core::SourceRecord,
    binding: Option<(&str, &str)>,
    cached_etag: Option<&str>,
    cached_size: Option<u64>,
    expected_etag: Option<&str>,
    expected_size: Option<u64>,
) -> bool {
    let etag_mismatch = |expected: &str| {
        cached_etag.is_none_or(|actual| {
            !reader_core::webdav::is_strong_etag(actual) || actual != expected
        })
    };
    let size_mismatch = |expected: u64| cached_size.is_some_and(|actual| actual != expected);
    source.metadata_placeholder
        && binding.is_some()
        && (source.dav_etag.as_deref().is_some_and(etag_mismatch)
            || expected_etag
                .filter(|etag| reader_core::webdav::is_strong_etag(etag))
                .is_some_and(etag_mismatch)
            || source.file_size.is_some_and(size_mismatch)
            || expected_size.is_some_and(size_mismatch))
}

fn is_first_lazy_materialization(
    source: &reader_core::SourceRecord,
    binding: Option<(&str, &str)>,
    cached_etag: Option<&str>,
    cached_size: Option<u64>,
    expected_etag: Option<&str>,
    expected_size: Option<u64>,
) -> bool {
    source.metadata_placeholder
        && source.content_missing
        && source.file_hash.is_none()
        && source.position.as_ref().and_then(|position| position.content_hash.as_deref()).is_none()
        && !placeholder_validators_mismatch(source, binding, cached_etag, cached_size, expected_etag, expected_size)
        && binding.is_some_and(|(account_id, href)| {
            source.dav_account_id.as_deref().is_none_or(|existing| existing == account_id)
                && source.dav_href.as_deref().is_some_and(|value| {
                    value.trim_start_matches('/') == href.trim_start_matches('/')
                })
        })
}

fn recover_source(
    store: &mut ReaderStore,
    source_id: &str,
    info: &reader_core::LocalFileInspection,
    binding: Option<(&str, &str)>,
    confirmation: RecoveryConfirmation<'_>,
) -> Result<SourceRecovery, String> {
    loop {
        let source = store.get_source(source_id).map_err(stage3::ipc_error)?
            .ok_or_else(|| stage3::ipc_error(reader_core::CoreError::NotFound("source".into())))?;
        if format_for_source(&source).map_err(stage3::ipc_error)? != info.format {
            return Err(stage3::ipc_error(reader_core::CoreError::UnsupportedFormat {
                path: info.file_name.clone(), detail: format!("Source expects {}", source.provider_id),
            }));
        }

        let mut hashes = source.file_hash.as_deref().into_iter()
            .chain(source.position.as_ref().and_then(|position| position.content_hash.as_deref()))
            .filter(|hash| !hash.trim().is_empty())
            .peekable();
        let validator_mismatch = placeholder_validators_mismatch(
            &source,
            binding,
            confirmation.cached_etag,
            confirmation.cached_size,
            confirmation.expected_etag,
            confirmation.expected_size,
        );
        let first_lazy_materialization = confirmation.verified_fresh
            && is_first_lazy_materialization(
                &source,
                binding,
                confirmation.cached_etag,
                confirmation.cached_size,
                confirmation.expected_etag,
                confirmation.expected_size,
            );
        let mismatch = if first_lazy_materialization {
            false
        } else if validator_mismatch {
            true
        } else if hashes.peek().is_some() {
            hashes.any(|hash| !hash.eq_ignore_ascii_case(&info.file_hash))
        } else {
            !source.identity_key.is_empty()
                && info.identity_key.as_deref() != Some(source.identity_key.as_str())
                && source.identity_key != format!("{}:sha256:{}", info.provider_id, &info.file_hash[..24])
        };
        let snapshot = serde_json::to_vec(&source).map_err(|err| err.to_string())?;
        let revision = local::sha256_bytes(&snapshot);
        let unverified_placeholder = source.metadata_placeholder && !first_lazy_materialization;
        let needs_preview = if confirmation.confirmed {
            confirmation.candidate_hash != Some(info.file_hash.as_str())
                || confirmation.source_revision != Some(revision.as_str())
        } else {
            mismatch || unverified_placeholder || (binding.is_none() && source.content_missing)
        };
        if needs_preview {
            let reason = if mismatch { "hash-or-identity" } else if confirmation.confirmed {
                "preview-changed"
            } else { "missing-content" };
            return Ok(SourceRecovery { resolved_source_id: source.source_id.clone(), source, mismatch, preview: Some((reason.into(), revision)) });
        }

        // Compare the same source snapshot again under the writer lock and commit
        // file binding + placeholder enrichment atomically after cover I/O succeeds.
        if let Some(updated) = store.materialize_dav_source_with_enrichment(
            source_id, info, binding, Some(&source), source.metadata_placeholder,
        ).map_err(stage3::ipc_error)? {
            return Ok(SourceRecovery { resolved_source_id: updated.source_id, source, mismatch, preview: None });
        }
    }
}

fn relink_local_source(
    store: &mut ReaderStore, source_id: &str, new_path: &str, confirmation: RecoveryConfirmation<'_>,
) -> Result<LocalBookOpenResult, String> {
    let target = Path::new(new_path.trim());
    if !target.is_file() {
        return Err(stage3::ipc_error(reader_core::CoreError::NotFound(target.display().to_string())));
    }
    let actual_fmt = local::detect_format_from_path(target).map_err(stage3::ipc_error)?;
    let existing = store.get_source(source_id).map_err(stage3::ipc_error)?
        .ok_or_else(|| stage3::ipc_error(reader_core::CoreError::NotFound("source".into())))?;
    if format_for_source(&existing).map_err(stage3::ipc_error)? != actual_fmt {
        return Err(stage3::ipc_error(reader_core::CoreError::UnsupportedFormat {
            path: target.display().to_string(), detail: format!("Source expects {}", existing.provider_id),
        }));
    }
    let inspection = local::inspect_local_file(target).map_err(stage3::ipc_error)?;
    let SourceRecovery { source, resolved_source_id, mismatch, preview } =
        recover_source(store, source_id, &inspection, None, confirmation)?;
    let prev_hash = source.position.as_ref().and_then(|p| p.content_hash.clone())
        .or_else(|| source.file_hash.clone());

    if let Some((reason, revision)) = preview {
        let work = store.get_work(&source.work_id).map_err(stage3::ipc_error)?
            .ok_or_else(|| stage3::ipc_error(reader_core::CoreError::NotFound("work".into())))?;
        return Ok(LocalBookOpenResult {
            source,
            work,
            format: actual_fmt,
            file_missing: true,
            content_changed: mismatch,
            confirmation_required: true,
            mismatch_reason: Some(reason),
            candidate_hash: Some(inspection.file_hash.clone()),
            source_revision: Some(revision),
            previous_hash: prev_hash,
            current_hash: Some(inspection.file_hash),
            epub: None,
            txt: None,
            pdf_page_count: None,
            detected_direction: inspection.detected_direction,
        });
    }
    let mut opened = open_local_book_inner(store, &resolved_source_id, prev_hash)?;
    opened.content_changed |= mismatch;
    Ok(opened)
}

fn format_for_source(source: &reader_core::SourceRecord) -> Result<LocalFormat, reader_core::CoreError> {
    match source.provider_id.as_str() {
        "local-epub" => Ok(LocalFormat::Epub),
        "local-pdf" => Ok(LocalFormat::Pdf),
        "local-txt" => Ok(LocalFormat::Txt),
        _ => local::detect_format_from_path(Path::new(&source.url)),
    }
}

fn open_local_book_inner(
    store: &mut ReaderStore,
    source_id: &str,
    previous_hash_override: Option<String>,
) -> Result<LocalBookOpenResult, String> {
    let mut source = store
        .get_source(source_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Source '{source_id}' not found"))?;
    let format = format_for_source(&source).map_err(stage3::ipc_error)?;
    let path = Path::new(&source.url);

    if source.content_missing || !path.is_file() {
        let work = store
            .get_work(&source.work_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("Work '{}' not found", source.work_id))?;
        let previous_hash = previous_hash_override
            .or_else(|| source.position.as_ref().and_then(|p| p.content_hash.clone()))
            .or_else(|| source.file_hash.clone());
        return Ok(LocalBookOpenResult {
            detected_direction: source.detected_direction,
            source,
            work,
            format,
            file_missing: true,
            confirmation_required: false,
            mismatch_reason: None,
            candidate_hash: None,
            source_revision: None,
            content_changed: false,
            previous_hash,
            current_hash: None,
            epub: None,
            txt: None,
            pdf_page_count: None,
        });
    }

    let (current_hash, current_size) = local::sha256_file(path).map_err(|e| e.to_string())?;
    let previous_hash = previous_hash_override
        .or_else(|| source.position.as_ref().and_then(|p| p.content_hash.clone()))
        .or_else(|| source.file_hash.clone());
    let content_changed = previous_hash
        .as_deref()
        .is_some_and(|prev| prev != current_hash);

    let mut epub = None;
    let mut txt = None;
    let mut pdf_page_count = None;
    let mut detected_direction = source.detected_direction;

    match format {
        LocalFormat::Epub => {
            let manifest = local::load_epub_manifest(path).map_err(|e| e.to_string())?;
            detected_direction = manifest.detected_direction;
            epub = Some(manifest);
            if !store.work_has_usable_cover(&source.work_id).unwrap_or(true) {
                if let Some((bytes, mime)) = local::extract_epub_cover(path) {
                    if bytes.len() <= reader_core::MAX_COVER_BYTES {
                        let _ = store.backfill_work_cover_bytes(&source.work_id, &bytes, &mime);
                    }
                }
            }
        }
        LocalFormat::Txt => {
            let doc = local::load_txt_document(path).map_err(|e| e.to_string())?;
            txt = Some(doc);
        }
        LocalFormat::Pdf => {
            let insp = local::inspect_pdf(path).map_err(|e| e.to_string())?;
            pdf_page_count = insp.page_count;
            detected_direction = insp.detected_direction;
        }
    }

    if content_changed || source.file_hash.is_none() || detected_direction != source.detected_direction {
        source = store
            .update_local_source_file(
                &source.source_id,
                &source.url,
                &current_hash,
                current_size,
                detected_direction,
            )
            .map_err(|e| e.to_string())?;
    }

    store
        .mark_work_opened(&source.work_id, &source.source_id)
        .map_err(|e| e.to_string())?;
    let work = store
        .get_work(&source.work_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Work '{}' not found", source.work_id))?;

    Ok(LocalBookOpenResult {
        source,
        work,
        format,
        file_missing: false,
        confirmation_required: false,
        mismatch_reason: None,
        candidate_hash: None,
        source_revision: None,
        content_changed,
        previous_hash,
        current_hash: Some(current_hash),
        epub,
        txt,
        pdf_page_count,
        detected_direction,
    })
}

#[tauri::command]
pub async fn load_epub_chapter(
    source_id: String,
    spine_index: usize,
    adapter: State<'_, BackendAdapter>,
) -> Result<EpubChapterPayload, String> {
    // Capture per-source generation + optional cached entry under one lock so in-flight loads
    // can never restore an invalidated cache entry after relink or detach.
    let (captured_gen, cached) = {
        let guard = adapter.epub_cache.lock().map_err(|e| e.to_string())?;
        (
            guard.current_generation(&source_id),
            guard.entries.get(&source_id).cloned(),
        )
    };

    let (path, file_hash, pre_cached, insert_gen) = if let Some(entry) = cached {
        if file_fingerprint(&entry.path) == Some((entry.file_len, entry.mtime_nanos)) {
            (entry.path.clone(), None, Some(entry), captured_gen)
        } else {
            let next_gen = {
                let mut guard = adapter.epub_cache.lock().map_err(|e| e.to_string())?;
                guard.invalidate(&source_id);
                guard.current_generation(&source_id)
            };
            let store = adapter.store.lock().map_err(|e| e.to_string())?;
            let source = store
                .get_source(&source_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("Source '{source_id}' not found"))?;
            // Do not reuse stale SQLite file_hash when the file fingerprint changed on disk.
            (PathBuf::from(source.url), None, None, next_gen)
        }
    } else {
        let store = adapter.store.lock().map_err(|e| e.to_string())?;
        let source = store
            .get_source(&source_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("Source '{source_id}' not found"))?;
        (PathBuf::from(source.url), source.file_hash, None, captured_gen)
    };

    let epub_cache = Arc::clone(&adapter.epub_cache);
    tokio::task::spawn_blocking(move || {
        let (manifest, cache_tag) = if let Some(entry) = pre_cached {
            (entry.manifest, entry.cache_tag)
        } else {
            let (file_len, mtime_nanos) = file_fingerprint(&path)
                .ok_or_else(|| format!("EPUB 檔案不存在：{}", path.display()))?;
            let manifest = Arc::new(local::load_epub_manifest(&path).map_err(|e| e.to_string())?);
            let cache_tag = make_cache_tag(file_hash.as_deref(), file_len, mtime_nanos);
            if let Ok(mut guard) = epub_cache.lock() {
                guard.insert_if_generation(
                    source_id.clone(),
                    insert_gen,
                    CachedEpubEntry {
                        path: path.clone(),
                        file_len,
                        mtime_nanos,
                        cache_tag: cache_tag.clone(),
                        manifest: Arc::clone(&manifest),
                    },
                );
            }
            (manifest, cache_tag)
        };
        let url_prefix = epub_asset_url_prefix(&source_id, &cache_tag);
        local::load_epub_chapter_with_manifest(&path, &manifest, spine_index, Some(&url_prefix))
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("EPUB 章節載入執行緒失敗：{e}"))?
}

#[tauri::command]
pub fn read_local_book_bytes(
    source_id: String,
    adapter: State<'_, BackendAdapter>,
) -> Result<tauri::ipc::Response, String> {
    let store = adapter.store.lock().map_err(|e| e.to_string())?;
    let source = store
        .get_source(&source_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Source '{source_id}' not found"))?;
    if !source.provider_id.starts_with("local-") {
        return Err("只允許讀取已登記的本機電子書來源".to_string());
    }
    let bytes = std::fs::read(&source.url).map_err(|e| e.to_string())?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
pub fn save_local_position(
    source_id: String,
    position: SourcePosition,
    direction_pref: Option<ReadingDirection>,
    page_turn_direction: Option<PageTurnDirection>,
    adapter: State<'_, BackendAdapter>,
) -> Result<Vec<WorkSummary>, String> {
    let mut store = adapter.store.lock().map_err(|e| e.to_string())?;
    store
        .save_local_position_with_prefs(&source_id, position, direction_pref, page_turn_direction)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn external_reader_back(app: AppHandle) -> Result<tauri_plugin_external_webview::BackResult, String> {
    external_webview::back(&app).await
}

#[tauri::command]
pub async fn finish_system_back(
    app: AppHandle,
    request_id: u32,
    handled: bool,
    accepted: Option<bool>,
) -> Result<(), String> {
    #[cfg(target_os = "android")]
    return tauri_plugin_external_webview::notify_back_unhandled(&app, request_id, handled, accepted.unwrap_or_default()).await;
    #[cfg(not(target_os = "android"))]
    {
        let _ = (app, request_id, handled, accepted);
        Ok(())
    }
}

#[tauri::command]
pub async fn finish_app_close(app: AppHandle, request_id: u32) -> Result<(), String> {
    #[cfg(desktop)]
    {
        use tauri::Manager as _;
        if let Some(coord) = app.try_state::<crate::CloseCoordinator>() {
            coord.finish(&app, request_id);
        }
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, request_id);
    }
    Ok(())
}

#[tauri::command]
pub async fn set_reading_mode(app: AppHandle, reading: bool) -> Result<(), String> {
    #[cfg(target_os = "android")]
    return tauri_plugin_external_webview::set_reading_mode(&app, reading).await;
    #[cfg(not(target_os = "android"))]
    {
        let _ = (app, reading);
        Ok(())
    }
}

#[tauri::command]
pub async fn take_pending_open_file(
    app: AppHandle,
) -> Result<Option<tauri_plugin_external_webview::PendingOpenFile>, String> {
    #[cfg(target_os = "android")]
    return tauri_plugin_external_webview::take_pending_open_file(&app).await;
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        Ok(None)
    }
}

#[tauri::command]
pub async fn get_battery_status(app: AppHandle) -> Result<crate::battery::BatteryStatus, String> {
    #[cfg(target_os = "android")]
    {
        let payload = tauri_plugin_external_webview::get_battery_status(&app).await?;
        Ok(crate::battery::BatteryStatus {
            level_percent: payload.level_percent,
            charging: payload.charging,
        })
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        Ok(crate::battery::read_desktop_battery_status().await)
    }
}

#[tauri::command]
pub async fn check_for_update(
    force: Option<bool>,
    adapter: State<'_, BackendAdapter>,
) -> Result<UpdateCheckResult, String> {
    let portable = adapter.portable;
    let force_check = force.unwrap_or(false);
    stage3::run(&adapter, move |store, _| {
        reader_core::check_for_update(
            &store,
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            portable,
            force_check,
        )
        .map_err(stage3::ipc_error)
    })
    .await
}

#[tauri::command]
pub async fn open_external_url(app: AppHandle, url: String) -> Result<(), String> {
    let safe_url = reader_core::validate_github_release_url(&url).map_err(stage3::ipc_error)?;
    #[cfg(target_os = "android")]
    {
        return tauri_plugin_external_webview::open_external_url(&app, &safe_url).await;
    }
    #[cfg(target_os = "windows")]
    {
        let _ = app;
        std::process::Command::new("explorer.exe")
            .arg(&safe_url)
            .spawn()
            .map_err(|e| format!("無法開啟瀏覽器：{e}"))?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let _ = app;
        std::process::Command::new("open")
            .arg(&safe_url)
            .spawn()
            .map_err(|e| format!("無法開啟瀏覽器：{e}"))?;
        Ok(())
    }
    #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
    {
        let _ = app;
        std::process::Command::new("xdg-open")
            .arg(&safe_url)
            .spawn()
            .map_err(|e| format!("無法開啟瀏覽器：{e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reader_core::{DavAccountInput, DavAccountPurpose, DavPreset, LocalFileInspection, LocalFormat, IdentifierQuality};

    fn sample_inspection(file_path: &str, hash: &str, identity_key: Option<&str>) -> LocalFileInspection {
        LocalFileInspection {
            format: LocalFormat::Epub,
            provider_id: "local-epub".into(),
            file_path: file_path.into(),
            file_name: "book.epub".into(),
            file_hash: hash.into(),
            file_size: 128,
            title: Some("Real Title".into()),
            author: Some("Real Author".into()),
            language: Some("zh-Hant".into()),
            series_name: None,
            volume_number: None,
            cover_data_url: None,
            edition_label: None,
            identity_key: identity_key.map(str::to_owned),
            identifier_quality: IdentifierQuality::Isbn,
            raw_identifiers: Vec::new(),
            detected_direction: Some(ReadingDirection::VerticalRl),
            metadata_incomplete: false,
            encoding: None,
            page_count: None,
            chapter_count: Some(1),
            total_chars: Some(100),
        }
    }

    #[test]
    fn placeholder_materializes_without_confirmation_while_hashless_known_identity_requires_confirmation() {
        let mut store = ReaderStore::open(Path::new(":memory:"), None).unwrap();
        store.save_dav_account(DavAccountInput {
            account_id: "acct".into(),
            name: "Books".into(),
            purpose: DavAccountPurpose::Books,
            preset: DavPreset::Custom,
            base_url: "https://books.example.test/dav/".into(),
            book_root_href: "/".into(),
            sync_href: String::new(),
            username: "reader".into(),
            secret: "pw".into(),
            clear_secret: false,
        }).unwrap();
        // Genuine placeholder with strong import-time ETag
        assert!(store.import_dav_metadata_record("acct", "novels/book.epub", "book.epub", Some(128), None, None, Some("\"etag-v1\"")).unwrap());
        let placeholder = store.list_works().unwrap()[0].editions[0].sources[0].clone();
        assert_eq!(placeholder.dav_etag.as_deref(), Some("\"etag-v1\""));
        assert!(is_first_lazy_materialization(&placeholder, Some(("acct", "novels/book.epub")), Some("\"etag-v1\""), Some(128), Some("\"etag-v1\""), Some(128)));
        // Equal-size remote replacement with different ETag (stored or listing) must NOT silently materialize.
        assert!(!is_first_lazy_materialization(&placeholder, Some(("acct", "novels/book.epub")), Some("\"etag-v2\""), Some(128), Some("\"etag-v1\""), Some(128)));

        // Synced placeholder (dav_account_id cleared across devices) still qualifies by dav_href + metadata_placeholder.
        let mut synced_placeholder = placeholder.clone();
        synced_placeholder.dav_account_id = None;
        synced_placeholder.dav_etag = None;
        assert!(is_first_lazy_materialization(&synced_placeholder, Some(("other-acct", "novels/book.epub")), None, Some(128), None, None));

        // Non-placeholder hashless source with a known real identity must NOT skip mismatch verification.
        let mut known_identity = placeholder.clone();
        known_identity.metadata_placeholder = false;
        known_identity.identity_key = "isbn:9784041099999".into();
        assert!(!is_first_lazy_materialization(&known_identity, Some(("acct", "novels/book.epub")), Some("\"etag-v1\""), Some(128), None, None));

        let inspection = sample_inspection("/tmp/book.epub", "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", Some("isbn:9784041000001"));
        // Equal-size remote replacement with a changed ETag requires confirmation and flags mismatch.
        let etag_changed = recover_source(
            &mut store,
            &placeholder.source_id,
            &inspection,
            Some(("acct", "novels/book.epub")),
            RecoveryConfirmation { confirmed: false, candidate_hash: None, source_revision: None, verified_fresh: true, cached_etag: Some("\"etag-v2\""), cached_size: Some(128), expected_etag: Some("\"etag-v1\""), expected_size: Some(128) },
        ).unwrap();
        assert!(etag_changed.mismatch);
        assert_eq!(etag_changed.preview.as_ref().map(|(r, _)| r.as_str()), Some("hash-or-identity"));

        // Stale cache must NOT silently finalize a placeholder (local or synced with empty identity_key).
        let stale_recovery = recover_source(
            &mut store,
            &placeholder.source_id,
            &inspection,
            Some(("acct", "novels/book.epub")),
            RecoveryConfirmation { confirmed: false, candidate_hash: None, source_revision: None, verified_fresh: false, cached_etag: Some("\"etag-v1\""), cached_size: Some(128), expected_etag: None, expected_size: None },
        ).unwrap();
        assert!(stale_recovery.preview.is_some());
        let sync_dir = std::env::temp_dir().join(format!("shuyu-sync-placeholder-{}", uuid::Uuid::new_v4()));
        let adapter_a = reader_core::sync::DirectorySyncAdapter::new("dir", sync_dir.clone());
        reader_core::sync::sync_with_adapter(&store, &adapter_a, "dev-a").unwrap();
        let mut store_b = ReaderStore::open(Path::new(":memory:"), None).unwrap();
        let adapter_b = reader_core::sync::DirectorySyncAdapter::new("dir", sync_dir.clone());
        reader_core::sync::sync_with_adapter(&store_b, &adapter_b, "dev-b").unwrap();
        let _ = std::fs::remove_dir_all(&sync_dir);
        let synced_src = store_b.list_works().unwrap()[0].editions[0].sources[0].clone();
        assert!(synced_src.identity_key.is_empty());
        assert!(synced_src.metadata_placeholder);
        let stale_synced_recovery = recover_source(
            &mut store_b,
            &synced_src.source_id,
            &inspection,
            Some(("acct-b", "novels/book.epub")),
            RecoveryConfirmation { confirmed: false, candidate_hash: None, source_revision: None, verified_fresh: false, cached_etag: None, cached_size: Some(128), expected_etag: None, expected_size: None },
        ).unwrap();
        assert_eq!(stale_synced_recovery.preview.as_ref().map(|(r, _)| r.as_str()), Some("missing-content"));
        // Selecting a different href for a synced placeholder must also require confirmation.
        let wrong_href_recovery = recover_source(
            &mut store_b,
            &synced_src.source_id,
            &inspection,
            Some(("acct-b", "novels/different.epub")),
            RecoveryConfirmation { confirmed: false, candidate_hash: None, source_revision: None, verified_fresh: true, cached_etag: None, cached_size: Some(128), expected_etag: None, expected_size: None },
        ).unwrap();
        assert_eq!(wrong_href_recovery.preview.as_ref().map(|(r, _)| r.as_str()), Some("missing-content"));

        // Verify recover_source flags mismatch on a non-placeholder hashless source with a different identity.
        let works = store.upsert_source_and_position(UpsertSourceInput {
            source_id: None,
            target_work_id: None,
            relation: None,
            provider_id: "local-epub".into(),
            identity_key: "isbn:9784041099999".into(),
            title: "Known Book".into(),
            author: "Known Author".into(),
            url: String::new(),
            language: None,
            series_name: None,
            volume_number: None,
            cover_data_url: None,
            file_hash: None,
            file_size: None,
            edition_label: None,
            detected_direction: None,
            direction_pref: Some(ReadingDirection::VerticalRl),
            page_turn_direction: None,
            position: None,
        }).unwrap();
        let known_src = works.iter().flat_map(|w| &w.editions).flat_map(|e| &e.sources)
            .find(|s| s.identity_key == "isbn:9784041099999").unwrap();
        store.bind_dav_source(&known_src.source_id, "acct", "novels/book.epub").unwrap();
        let recovery = recover_source(
            &mut store,
            &known_src.source_id,
            &inspection,
            Some(("acct", "novels/book.epub")),
            RecoveryConfirmation { confirmed: false, candidate_hash: None, source_revision: None, verified_fresh: true, cached_etag: None, cached_size: Some(128), expected_etag: None, expected_size: None },
        ).unwrap();
        assert!(recovery.mismatch);
        assert_eq!(recovery.preview.as_ref().map(|(r, _)| r.as_str()), Some("hash-or-identity"));
    }
}
