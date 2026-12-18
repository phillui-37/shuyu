mod backend_adapter;
mod battery;
mod external_webview;

use backend_adapter::BackendAdapter;
use reader_core::{cache::BookCache, resolve_data_dir, ReaderStore};
use std::path::PathBuf;
use tauri::Manager;

fn find_seed_profiles_dir(app: &tauri::App, exe_dir: Option<&std::path::Path>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = exe_dir {
        candidates.push(dir.join("site-profiles"));
    }
    if let Ok(res_dir) = app.path().resource_dir() {
        candidates.push(res_dir.join("site-profiles"));
        candidates.push(res_dir.clone());
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("site-profiles"));
        if let Some(parent) = cwd.parent() {
            candidates.push(parent.join("site-profiles"));
        }
    }
    candidates.into_iter().find(|p| p.join("bilinovel.json").exists())
}

fn epub_error_response(status: u16, msg: &str) -> tauri::http::Response<Vec<u8>> {
    tauri::http::Response::builder()
        .status(status)
        .header("Content-Type", "text/plain; charset=utf-8")
        .header("X-Content-Type-Options", "nosniff")
        .body(msg.as_bytes().to_vec())
        .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
}

#[cfg(desktop)]
pub(crate) struct CloseCoordinator {
    allow_close: std::sync::atomic::AtomicBool,
    closing: std::sync::atomic::AtomicBool,
    request_id: std::sync::atomic::AtomicU32,
}

#[cfg(desktop)]
impl CloseCoordinator {
    fn new() -> Self {
        Self {
            allow_close: std::sync::atomic::AtomicBool::new(false),
            closing: std::sync::atomic::AtomicBool::new(false),
            request_id: std::sync::atomic::AtomicU32::new(0),
        }
    }

    pub(crate) fn finish(&self, app: &tauri::AppHandle, request_id: u32) {
        use std::sync::atomic::Ordering;
        if self.closing.load(Ordering::Acquire)
            && self.request_id.load(Ordering::Acquire) == request_id
            && !self.allow_close.swap(true, Ordering::AcqRel)
        {
            if let Some(window) = app.get_window("main") {
                if window.close().is_err() {
                    let _ = window.destroy();
                }
            }
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_external_webview::init())
        .register_asynchronous_uri_scheme_protocol("epub", |ctx, req, responder| {
            // Only the trusted main reader webview may access local EPUB image assets.
            if ctx.webview_label() != "main" {
                responder.respond(epub_error_response(403, "Forbidden"));
                return;
            }
            if req.method() != tauri::http::Method::GET {
                responder.respond(epub_error_response(405, "Method Not Allowed"));
                return;
            }
            let raw_path = req.uri().path().trim_start_matches('/').to_string();
            let mut parts = raw_path.splitn(3, '/');
            let (Some(source_id), Some(cache_tag), Some(entry_path)) = (
                parts.next().map(str::to_string),
                parts.next().map(str::to_string),
                parts.next().map(str::to_string),
            ) else {
                responder.respond(epub_error_response(400, "Invalid EPUB asset URL"));
                return;
            };
            let app_handle = ctx.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                let adapter = app_handle.state::<BackendAdapter>();
                let path = match adapter.resolve_epub_source_for_protocol(&source_id, &cache_tag) {
                    Ok(p) => p,
                    Err(e) => {
                        let status = if e.contains("只允許") { 403 } else { 404 };
                        responder.respond(epub_error_response(status, &e));
                        return;
                    }
                };
                match reader_core::local::read_epub_image_asset(&path, &entry_path) {
                    Ok((bytes, mime)) => {
                        let resp = tauri::http::Response::builder()
                            .status(200)
                            .header("Content-Type", mime)
                            .header("Cache-Control", "private, max-age=3600, immutable")
                            .header("Access-Control-Allow-Origin", "*")
                            .header("X-Content-Type-Options", "nosniff")
                            .header("Content-Security-Policy", "default-src 'none'; style-src 'unsafe-inline'")
                            .body(bytes)
                            .unwrap_or_else(|_| epub_error_response(500, "Failed to build response"));
                        responder.respond(resp);
                    }
                    Err(reader_core::CoreError::UnsupportedFormat { detail, .. }) => {
                        responder.respond(epub_error_response(403, &detail));
                    }
                    Err(e) => {
                        responder.respond(epub_error_response(404, &e.to_string()));
                    }
                }
            });
        })
        .register_asynchronous_uri_scheme_protocol("cover", |ctx, req, responder| {
            // Only the trusted main reader webview may access cached bookshelf thumbnails.
            if ctx.webview_label() != "main" {
                responder.respond(epub_error_response(403, "Forbidden"));
                return;
            }
            if req.method() != tauri::http::Method::GET {
                responder.respond(epub_error_response(405, "Method Not Allowed"));
                return;
            }
            let raw_name = req.uri().path().trim_start_matches('/').to_string();
            let Some((sha256, ext, mime)) = reader_core::parse_cover_filename(&raw_name) else {
                responder.respond(epub_error_response(400, "Invalid cover asset URL"));
                return;
            };
            let file_name = format!("{sha256}.{ext}");
            let app_handle = ctx.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                let adapter = app_handle.state::<BackendAdapter>();
                let path = adapter.data_dir.join("covers").join(&file_name);
                match std::fs::read(&path) {
                    Ok(bytes) => {
                        let resp = tauri::http::Response::builder()
                            .status(200)
                            .header("Content-Type", mime)
                            .header("Cache-Control", "private, max-age=31536000, immutable")
                            .header("Access-Control-Allow-Origin", "*")
                            .header("X-Content-Type-Options", "nosniff")
                            .header("Content-Security-Policy", "default-src 'none'")
                            .body(bytes)
                            .unwrap_or_else(|_| epub_error_response(500, "Failed to build response"));
                        responder.respond(resp);
                    }
                    Err(_) => {
                        responder.respond(epub_error_response(404, "Cover not found"));
                    }
                }
            });
        })
        .setup(|app| {
            let win_cfg = app
                .config()
                .app
                .windows
                .first()
                .cloned()
                .ok_or_else(|| std::io::Error::other("Missing main window config"))?;

            // Register managed state before creating the main webview so startup IPC
            // commands and epub:// protocol handlers never race app.manage().
            let fallback_data_dir = app.path().app_data_dir()?;
            let exe_path = std::env::current_exe().unwrap_or_default();
            let (data_dir, portable) = resolve_data_dir(&exe_path, &fallback_data_dir);
            std::fs::create_dir_all(&data_dir)?;

            let book_cache = BookCache::new(&data_dir)?;
            let seed_dir = find_seed_profiles_dir(app, exe_path.parent());
            let db_path = data_dir.join("reader.db");
            let store = ReaderStore::open(&db_path, seed_dir.as_deref())
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            if store
                .list_profiles()
                .map(|list| list.is_empty())
                .unwrap_or(false)
            {
                for raw in [
                    include_str!("../../site-profiles/bilinovel.json"),
                    include_str!("../../site-profiles/kindle-jp.json"),
                ] {
                    let _ = store.save_site_profile(raw);
                }
            }

            app.manage(BackendAdapter::new(store, data_dir.clone(), db_path, book_cache, portable));
            #[cfg(desktop)]
            app.manage(external_webview::ExternalWebviewState::new(
                data_dir.join("webview-profile"),
            ));
            #[cfg(desktop)]
            app.manage(CloseCoordinator::new());

            #[cfg(desktop)]
            {
                let window = tauri::window::WindowBuilder::from_config(app, &win_cfg)?.build()?;
                let main_webview = tauri::webview::WebviewBuilder::new(
                    "main",
                    tauri::WebviewUrl::App(Default::default()),
                )
                .auto_resize();
                window.add_child(
                    main_webview,
                    tauri::LogicalPosition::new(0.0, 0.0),
                    tauri::LogicalSize::new(win_cfg.width, win_cfg.height),
                )?;

                use tauri::Emitter as _;
                let handle = app.handle().clone();
                window.on_window_event(move |event| {
                    let state = match event {
                        tauri::WindowEvent::CloseRequested { api, .. } => {
                            let coord = handle.state::<CloseCoordinator>();
                            if coord.allow_close.load(std::sync::atomic::Ordering::Acquire) {
                                return;
                            }
                            api.prevent_close();
                            if coord.closing.swap(true, std::sync::atomic::Ordering::AcqRel) {
                                return;
                            }
                            let req_id =
                                coord.request_id.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
                            let _ = handle.emit_to(
                                "main",
                                "app-close-requested",
                                serde_json::json!({ "requestId": req_id }),
                            );
                            let watchdog_handle = handle.clone();
                            tauri::async_runtime::spawn(async move {
                                tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                                watchdog_handle
                                    .state::<CloseCoordinator>()
                                    .finish(&watchdog_handle, req_id);
                            });
                            return;
                        }
                        tauri::WindowEvent::Focused(true) => "resumed",
                        tauri::WindowEvent::Focused(false) => "paused",
                        tauri::WindowEvent::Resized(_) | tauri::WindowEvent::ScaleFactorChanged { .. } => {
                            let _ = external_webview::sync_bounds(&handle);
                            "resized"
                        }
                        _ => return,
                    };
                    let _ = handle.emit_to("main", "app-lifecycle-state", serde_json::json!({ "state": state }));
                });
            }

            #[cfg(mobile)]
            {
                tauri::WebviewWindowBuilder::from_config(app, &win_cfg)?.build()?;
            }

            Ok(())
        })
        .invoke_handler(invoke_handler())
        .run(tauri::generate_context!())
        .expect("error while running Shuyu");
}

#[cfg(dev_checks)]
fn invoke_handler() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        backend_adapter::get_bootstrap_state,
        backend_adapter::save_reader_settings,
        backend_adapter::save_work_cover,
        backend_adapter::save_site_profile,
        backend_adapter::validate_site_profile,
        backend_adapter::export_site_profile,
        backend_adapter::test_live_site_profile,
        backend_adapter::set_provider_spread_acceptance,
        backend_adapter::test_site_profile,
        backend_adapter::open_external_reader,
        backend_adapter::set_external_reader_visible,
        backend_adapter::close_external_reader,
        backend_adapter::external_reader_back,
        backend_adapter::finish_system_back,
        backend_adapter::finish_app_close,
        backend_adapter::set_reading_mode,
        backend_adapter::take_pending_open_file,
        backend_adapter::get_battery_status,
        backend_adapter::check_for_update,
        backend_adapter::open_external_url,
        backend_adapter::probe_external_page,
        backend_adapter::upsert_source_and_position,
        backend_adapter::restore_external_position,
        backend_adapter::set_work_status,
        backend_adapter::set_shelf_tags,
        backend_adapter::rename_series,
        backend_adapter::update_work_details,
        backend_adapter::detach_source,
        backend_adapter::save_stage1_check,
        backend_adapter::pick_local_book_file,
        backend_adapter::import_local_file_bytes,
        backend_adapter::inspect_local_file,
        backend_adapter::match_local_candidates,
        backend_adapter::open_local_book,
        backend_adapter::relink_local_source_file,
        backend_adapter::load_epub_chapter,
        backend_adapter::read_local_book_bytes,
        backend_adapter::save_local_position,
        backend_adapter::stage3::list_webdav_configs,
        backend_adapter::stage3::get_webdav_config,
        backend_adapter::stage3::save_webdav_config,
        backend_adapter::stage3::test_webdav_connection,
        backend_adapter::stage3::list_webdav_directory,
        backend_adapter::stage3::get_cached_webdav_directory,
        backend_adapter::stage3::batch_import_webdav_records,
        backend_adapter::stage3::cache_webdav_book,
        backend_adapter::stage3::get_book_cache_status,
        backend_adapter::stage3::set_book_cache_limit,
        backend_adapter::stage3::clear_book_cache_entry,
        backend_adapter::stage3::clear_all_book_cache,
        backend_adapter::stage3::clear_source_cache,
        backend_adapter::stage3::delete_source,
        backend_adapter::stage3::delete_work,
        backend_adapter::stage3::get_sync_state,
        backend_adapter::stage3::set_sync_offline,
        backend_adapter::stage3::set_sync_schema_version,
        backend_adapter::stage3::sync_now,
        backend_adapter::stage3::upgrade_sync_schema_v2,
        backend_adapter::stage3::sync_manual_checks,
        backend_adapter::stage3::add_debug_feedback,
        backend_adapter::stage3::remove_debug_feedback,
        backend_adapter::stage3::clear_debug_feedback,
        backend_adapter::stage3::sync_debug_feedback,
        backend_adapter::stage3::resolve_sync_conflict,
    ]
}

#[cfg(not(dev_checks))]
fn invoke_handler() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        backend_adapter::get_bootstrap_state,
        backend_adapter::save_reader_settings,
        backend_adapter::save_work_cover,
        backend_adapter::save_site_profile,
        backend_adapter::validate_site_profile,
        backend_adapter::export_site_profile,
        backend_adapter::test_live_site_profile,
        backend_adapter::test_site_profile,
        backend_adapter::open_external_reader,
        backend_adapter::set_external_reader_visible,
        backend_adapter::close_external_reader,
        backend_adapter::external_reader_back,
        backend_adapter::finish_system_back,
        backend_adapter::finish_app_close,
        backend_adapter::set_reading_mode,
        backend_adapter::take_pending_open_file,
        backend_adapter::get_battery_status,
        backend_adapter::check_for_update,
        backend_adapter::open_external_url,
        backend_adapter::probe_external_page,
        backend_adapter::upsert_source_and_position,
        backend_adapter::restore_external_position,
        backend_adapter::set_work_status,
        backend_adapter::set_shelf_tags,
        backend_adapter::rename_series,
        backend_adapter::update_work_details,
        backend_adapter::detach_source,
        backend_adapter::pick_local_book_file,
        backend_adapter::import_local_file_bytes,
        backend_adapter::inspect_local_file,
        backend_adapter::match_local_candidates,
        backend_adapter::open_local_book,
        backend_adapter::relink_local_source_file,
        backend_adapter::load_epub_chapter,
        backend_adapter::read_local_book_bytes,
        backend_adapter::save_local_position,
        backend_adapter::stage3::list_webdav_configs,
        backend_adapter::stage3::get_webdav_config,
        backend_adapter::stage3::save_webdav_config,
        backend_adapter::stage3::test_webdav_connection,
        backend_adapter::stage3::list_webdav_directory,
        backend_adapter::stage3::get_cached_webdav_directory,
        backend_adapter::stage3::batch_import_webdav_records,
        backend_adapter::stage3::cache_webdav_book,
        backend_adapter::stage3::get_book_cache_status,
        backend_adapter::stage3::set_book_cache_limit,
        backend_adapter::stage3::clear_book_cache_entry,
        backend_adapter::stage3::clear_all_book_cache,
        backend_adapter::stage3::clear_source_cache,
        backend_adapter::stage3::delete_source,
        backend_adapter::stage3::delete_work,
        backend_adapter::stage3::get_sync_state,
        backend_adapter::stage3::set_sync_offline,
        backend_adapter::stage3::set_sync_schema_version,
        backend_adapter::stage3::sync_now,
        backend_adapter::stage3::upgrade_sync_schema_v2,
        backend_adapter::stage3::resolve_sync_conflict,
    ]
}
