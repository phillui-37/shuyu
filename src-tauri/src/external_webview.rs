use std::time::Duration;
use tauri::AppHandle;

#[cfg(desktop)]
mod desktop {
    use std::{
        collections::HashMap,
        path::PathBuf,
        sync::{Arc, Mutex},
        time::Duration,
    };
    use tauri::{
        webview::{NewWindowResponse, PageLoadEvent, Webview, WebviewBuilder},
        AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, WebviewUrl, Wry,
    };
    use tokio::sync::oneshot;
    use uuid::Uuid;

    struct LayoutMeta {
        visible: bool,
        header_height_logical: f64,
    }

    pub struct ExternalWebviewState {
        webview: Mutex<Option<Webview<Wry>>>,
        layout: Mutex<LayoutMeta>,
        profile_dir: PathBuf,
        pending: Arc<Mutex<HashMap<String, oneshot::Sender<String>>>>,
    }

    struct PendingRequest<'a> {
        state: &'a ExternalWebviewState,
        id: String,
    }

    impl Drop for PendingRequest<'_> {
        fn drop(&mut self) {
            if let Ok(mut pending) = self.state.pending.lock() {
                pending.remove(&self.id);
            }
        }
    }

    impl ExternalWebviewState {
        pub fn new(profile_dir: PathBuf) -> Self {
            Self {
                webview: Mutex::new(None),
                layout: Mutex::new(LayoutMeta {
                    visible: false,
                    header_height_logical: 48.0,
                }),
                profile_dir,
                pending: Arc::new(Mutex::new(HashMap::new())),
            }
        }
    }

    fn apply_bounds(
        app: &AppHandle,
        webview: &Webview<Wry>,
        header_height_logical: f64,
    ) -> Result<(), String> {
        let window = app.get_window("main").ok_or("Main window not found")?;
        let factor = window.scale_factor().map_err(|e| e.to_string())?;
        let physical = window.inner_size().map_err(|e| e.to_string())?;
        let width = (physical.width as f64 / factor).max(200.0);
        let height = (physical.height as f64 / factor - header_height_logical).max(120.0);
        webview
            .set_position(LogicalPosition::new(0.0, header_height_logical))
            .map_err(|e| e.to_string())?;
        webview
            .set_size(LogicalSize::new(width, height))
            .map_err(|e| e.to_string())
    }

    pub fn sync_bounds(app: &AppHandle) -> Result<(), String> {
        let state = app.state::<ExternalWebviewState>();
        let meta = state.layout.lock().map_err(|e| e.to_string())?;
        if !meta.visible {
            return Ok(());
        }
        let header = meta.header_height_logical;
        drop(meta);
        let guard = state.webview.lock().map_err(|e| e.to_string())?;
        if let Some(webview) = guard.as_ref() {
            apply_bounds(app, webview, header)?;
        }
        Ok(())
    }

    pub async fn back(app: &AppHandle) -> Result<tauri_plugin_external_webview::BackResult, String> {
        let state = app.state::<ExternalWebviewState>();
        let visible = state.layout.lock().map_err(|e| e.to_string())?.visible;
        let webview = state.webview.lock().map_err(|e| e.to_string())?.clone();
        let Some(webview) = webview.filter(|_| visible) else {
            return Ok(tauri_plugin_external_webview::BackResult { handled: false });
        };
        let (send, receive) = oneshot::channel();
        webview.with_webview(move |view| {
            let _ = send.send(go_back(view));
        }).map_err(|error| error.to_string())?;
        let handled = tokio::time::timeout(Duration::from_secs(2), receive)
            .await.map_err(|_| "Timed out checking external WebView history".to_string())?
            .map_err(|error| error.to_string())??;
        Ok(tauri_plugin_external_webview::BackResult { handled })
    }

    #[cfg(target_os = "windows")]
    fn go_back(view: tauri::webview::PlatformWebview) -> Result<bool, String> {
        // with_webview runs on the owning WebView2 UI thread.
        unsafe {
            let core = view.controller().CoreWebView2().map_err(|error| error.to_string())?;
            let mut can_go_back = Default::default();
            core.CanGoBack(&mut can_go_back).map_err(|error| error.to_string())?;
            if can_go_back.as_bool() {
                core.GoBack().map_err(|error| error.to_string())?;
            }
            Ok(can_go_back.as_bool())
        }
    }

    #[cfg(target_os = "linux")]
    fn go_back(view: tauri::webview::PlatformWebview) -> Result<bool, String> {
        use webkit2gtk::WebViewExt as _;
        let view = view.inner();
        let can_go_back = view.can_go_back();
        if can_go_back {
            view.go_back();
        }
        Ok(can_go_back)
    }

    #[cfg(target_os = "macos")]
    fn go_back(view: tauri::webview::PlatformWebview) -> Result<bool, String> {
        // Tauri supplies a live WKWebView on its owning main thread.
        let view = unsafe { &*view.inner().cast::<objc2_web_kit::WKWebView>() };
        Ok(unsafe { view.canGoBack() && view.goBack().is_some() })
    }

    pub fn current_url(app: &AppHandle) -> Option<String> {
        let state = app.state::<ExternalWebviewState>();
        let guard = state.webview.lock().ok()?;
        guard.as_ref()?.url().ok().map(|u| u.to_string())
    }

    pub fn open(app: &AppHandle, url: &str, header_height_logical: f64) -> Result<String, String> {
        let parsed_url: url::Url = url.parse().map_err(|e: url::ParseError| e.to_string())?;
        let state = app.state::<ExternalWebviewState>();
        {
            let mut meta = state.layout.lock().map_err(|e| e.to_string())?;
            meta.visible = true;
            meta.header_height_logical = header_height_logical;
        }
        std::fs::create_dir_all(&state.profile_dir).map_err(|e| e.to_string())?;

        let mut current = state.webview.lock().map_err(|e| e.to_string())?;
        if let Some(webview) = current.as_ref() {
            let same_url = webview
                .url()
                .ok()
                .is_some_and(|existing| existing == parsed_url);
            if !same_url {
                webview.navigate(parsed_url).map_err(|e| e.to_string())?;
            }
            apply_bounds(app, webview, header_height_logical)?;
            webview.show().map_err(|e| e.to_string())?;
        } else {
            let pending = state.pending.clone();
            let app_for_title = app.clone();
            let app_for_new_window = app.clone();
            let webview_builder = WebviewBuilder::new(
                "external-reader",
                WebviewUrl::External(parsed_url),
            )
            .data_directory(state.profile_dir.clone())
            .on_new_window(move |url, _features| {
                if matches!(url.scheme(), "http" | "https") {
                    let handle = app_for_new_window.clone();
                    let nav_url = url.clone();
                    let _ = handle.clone().run_on_main_thread(move || {
                        if let Ok(guard) = handle.state::<ExternalWebviewState>().webview.lock() {
                            if let Some(wv) = guard.as_ref() {
                                let _ = wv.navigate(nav_url);
                            }
                        }
                    });
                }
                NewWindowResponse::Deny
            })
            .on_page_load({
                let app_handle = app.clone();
                move |_webview, payload| {
                    if matches!(payload.event(), PageLoadEvent::Started | PageLoadEvent::Finished) {
                        let _ = app_handle.emit_to(
                            "main",
                            "external-reader-navigated",
                            serde_json::json!({
                                "url": payload.url().as_str(),
                                "pageTitle": None::<String>,
                                "phase": if matches!(payload.event(), PageLoadEvent::Started) { "started" } else { "finished" }
                            }),
                        );
                    }
                }
            })
            .on_document_title_changed(move |webview, title| {
                if let Some(rest) = title.strip_prefix("__SHUYU_IPC__") {
                    if let Some((request_id, payload)) = rest.split_once(':') {
                        if let Ok(mut waiting) = pending.lock() {
                            if let Some(sender) = waiting.remove(request_id) {
                                let _ = sender.send(payload.to_owned());
                                return;
                            }
                        }
                    }
                }
                if title.starts_with("__SHUYU_IPC__") { return; }
                let live_url = webview.url().map(|u| u.to_string()).unwrap_or_default();
                let _ = app_for_title.emit_to(
                    "main",
                    "external-reader-navigated",
                    serde_json::json!({
                        "url": live_url,
                        "pageTitle": title,
                        "phase": "title"
                    }),
                );
            });

            let window = app.get_window("main").ok_or("Main window not found")?;
            let factor = window.scale_factor().map_err(|e| e.to_string())?;
            let physical = window.inner_size().map_err(|e| e.to_string())?;
            let width = (physical.width as f64 / factor).max(200.0);
            let height = (physical.height as f64 / factor - header_height_logical).max(120.0);
            let child = window
                .add_child(
                    webview_builder,
                    LogicalPosition::new(0.0, header_height_logical),
                    LogicalSize::new(width, height),
                )
                .map_err(|e| e.to_string())?;
            *current = Some(child);
        }
        Ok(url.to_owned())
    }

    pub fn set_visible(
        app: &AppHandle,
        visible: bool,
        header_height_logical: f64,
    ) -> Result<(), String> {
        let state = app.state::<ExternalWebviewState>();
        {
            let mut meta = state.layout.lock().map_err(|e| e.to_string())?;
            meta.visible = visible;
            meta.header_height_logical = header_height_logical;
        }
        let guard = state.webview.lock().map_err(|e| e.to_string())?;
        if let Some(webview) = guard.as_ref() {
            if visible {
                apply_bounds(app, webview, header_height_logical)?;
                webview.show().map_err(|e| e.to_string())?;
            } else {
                webview.hide().map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    pub fn close(app: &AppHandle) -> Result<(), String> {
        let state = app.state::<ExternalWebviewState>();
        {
            let mut meta = state.layout.lock().map_err(|e| e.to_string())?;
            meta.visible = false;
        }
        if let Some(webview) = state.webview.lock().map_err(|e| e.to_string())?.take() {
            webview.close().map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub async fn eval_js_with_result(
        app: &AppHandle,
        script: &str,
        timeout: Duration,
    ) -> Result<String, String> {
        let state = app.state::<ExternalWebviewState>();
        let webview = state
            .webview
            .lock()
            .map_err(|e| e.to_string())?
            .clone()
            .ok_or("External WebView is not open")?;
        let request_id = Uuid::new_v4().to_string();
        let (sender, receiver) = oneshot::channel();
        state
            .pending
            .lock()
            .map_err(|e| e.to_string())?
            .insert(request_id.clone(), sender);

        let _pending_request = PendingRequest { state: &state, id: request_id.clone() };
        let req_id_json = serde_json::to_string(&request_id).map_err(|e| e.to_string())?;
        let wrapped = format!(
            "(async()=>{{const __id={req_id_json};const __previous=document.title;const __old=__previous.startsWith('__SHUYU_IPC__')?window.__shuyu_original_title||'':__previous;window.__shuyu_original_title=__old;try{{const __v=await (\n{script}\n);document.title='__SHUYU_IPC__'+__id+':'+JSON.stringify({{ok:true,data:__v}});}}catch(__e){{document.title='__SHUYU_IPC__'+__id+':'+JSON.stringify({{ok:false,error:String(__e&&__e.message?__e.message:__e)}});}}setTimeout(()=>{{if(document.title.startsWith('__SHUYU_IPC__'+__id+':'))document.title=__old;}},35);}})()"
        );
        webview.eval(&wrapped).map_err(|e| e.to_string())?;

        let raw_envelope = match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => return Err("External WebView IPC channel closed".into()),
            Err(_) => {
                return Err("Timed out waiting for external WebView script result".into());
            }
        };

        let envelope: serde_json::Value =
            serde_json::from_str(&raw_envelope).map_err(|e| e.to_string())?;
        if envelope.get("ok").and_then(|v| v.as_bool()) == Some(true) {
            serde_json::to_string(envelope.get("data").unwrap_or(&serde_json::Value::Null))
                .map_err(|e| e.to_string())
        } else {
            Err(envelope
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown JS evaluation error")
                .to_owned())
        }
    }
}

#[cfg(desktop)]
pub use desktop::{back, sync_bounds, ExternalWebviewState};

#[cfg(desktop)]
pub async fn current_url(app: &AppHandle) -> Option<String> {
    desktop::current_url(app)
}

#[cfg(desktop)]
pub async fn open(
    app: &AppHandle,
    _provider_id: &str,
    url: &str,
    header_height_logical: f64,
) -> Result<String, String> {
    desktop::open(app, url, header_height_logical)
}

#[cfg(desktop)]
pub async fn set_visible(
    app: &AppHandle,
    visible: bool,
    header_height_logical: f64,
) -> Result<(), String> {
    desktop::set_visible(app, visible, header_height_logical)
}

#[cfg(desktop)]
pub async fn close(app: &AppHandle) -> Result<(), String> {
    desktop::close(app)
}

#[cfg(desktop)]
pub async fn eval_js_with_result(
    app: &AppHandle,
    script: &str,
    timeout: Duration,
) -> Result<String, String> {
    desktop::eval_js_with_result(app, script, timeout).await
}

#[cfg(target_os = "android")]
mod mobile {
    use serde::Deserialize;
    use std::time::Duration;
    use tauri::{AppHandle, Manager};

    #[derive(Deserialize)]
    pub struct StringValueResponse {
        pub value: Option<String>,
    }

    pub async fn current_url(app: &AppHandle) -> Option<String> {
        let resp: StringValueResponse = app
            .state::<tauri_plugin_external_webview::AndroidPlugin<tauri::Wry>>()
            .0
            .run_mobile_plugin_async("currentUrl", ())
            .await
            .ok()?;
        resp.value
    }

    pub async fn open(
        app: &AppHandle,
        url: &str,
        header_height_logical: f64,
    ) -> Result<String, String> {
        let resp: StringValueResponse = app
            .state::<tauri_plugin_external_webview::AndroidPlugin<tauri::Wry>>()
            .0
            .run_mobile_plugin_async(
                "open",
                serde_json::json!({"url": url, "headerHeightLogical": header_height_logical}),
            )
            .await
            .map_err(|e| e.to_string())?;
        Ok(resp.value.unwrap_or_else(|| url.to_owned()))
    }

    pub async fn set_visible(
        app: &AppHandle,
        visible: bool,
        header_height_logical: f64,
    ) -> Result<(), String> {
        let _: serde_json::Value = app
            .state::<tauri_plugin_external_webview::AndroidPlugin<tauri::Wry>>()
            .0
            .run_mobile_plugin_async(
                "setVisible",
                serde_json::json!({"visible": visible, "headerHeightLogical": header_height_logical}),
            )
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub async fn close(app: &AppHandle) -> Result<(), String> {
        let _: serde_json::Value = app
            .state::<tauri_plugin_external_webview::AndroidPlugin<tauri::Wry>>()
            .0
            .run_mobile_plugin_async("close", ())
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub async fn eval_js_with_result(
        app: &AppHandle,
        script: &str,
        timeout: Duration,
    ) -> Result<String, String> {
        let state = app.state::<tauri_plugin_external_webview::AndroidPlugin<tauri::Wry>>();
        let resp = tokio::time::timeout(
            timeout,
            state.0.run_mobile_plugin_async::<StringValueResponse>(
                "evalJs",
                serde_json::json!({"script": script, "timeoutMs": timeout.as_millis() as u64 + 250}),
            ),
        )
        .await
            .map_err(|_| "Timed out waiting for Android WebView script result".to_string())?
            .map_err(|e| e.to_string())?;
        resp.value
            .ok_or_else(|| "Empty response from Android WebView script".into())
    }
}

#[cfg(target_os = "android")]
pub async fn current_url(app: &AppHandle) -> Option<String> {
    mobile::current_url(app).await
}

#[cfg(target_os = "android")]
pub async fn open(
    app: &AppHandle,
    _provider_id: &str,
    url: &str,
    header_height_logical: f64,
) -> Result<String, String> {
    mobile::open(app, url, header_height_logical).await
}

#[cfg(target_os = "android")]
pub async fn set_visible(
    app: &AppHandle,
    visible: bool,
    header_height_logical: f64,
) -> Result<(), String> {
    mobile::set_visible(app, visible, header_height_logical).await
}

#[cfg(target_os = "android")]
pub async fn close(app: &AppHandle) -> Result<(), String> {
    mobile::close(app).await
}

#[cfg(target_os = "android")]
pub async fn eval_js_with_result(
    app: &AppHandle,
    script: &str,
    timeout: Duration,
) -> Result<String, String> {
    mobile::eval_js_with_result(app, script, timeout).await
}

#[derive(serde::Deserialize)]
struct PageSnapshot {
    url: String,
    html: String,
}

#[cfg(desktop)]
async fn read_page_snapshot(app: &AppHandle) -> Result<PageSnapshot, String> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};

    // Native title-change events carry bounded payloads, so a full page needs multiple frames.
    let key = format!("__shuyu_snapshot_{}", uuid::Uuid::new_v4().simple());
    let begin = format!(
        r#"(() => {{
            const bytes = new TextEncoder().encode(document.documentElement.outerHTML);
            window.{key} = bytes;
            setTimeout(() => delete window.{key}, 30000);
            return {{ url: location.href, size: bytes.length }};
        }})()"#
    );
    #[derive(serde::Deserialize)]
    struct SnapshotStart {
        url: String,
        size: usize,
    }
    let raw = eval_js_with_result(app, &begin, Duration::from_secs(4)).await?;
    let start: SnapshotStart = serde_json::from_str(&raw)
        .map_err(|_| "The WebView did not return the page snapshot header".to_string())?;
    const CHUNK_BYTES: usize = 2400;
    let html = tokio::time::timeout(Duration::from_secs(20), async {
        let mut html = Vec::new();
        for offset in (0..start.size).step_by(CHUNK_BYTES) {
            let end = offset.saturating_add(CHUNK_BYTES).min(start.size);
            let script = format!(
                r#"(() => {{
                    const bytes = window.{key};
                    if (!bytes) throw new Error("The external page changed");
                    const part = btoa(String.fromCharCode(...bytes.subarray({offset}, {end})));
                    if ({end} === bytes.length) delete window.{key};
                    return part;
                }})()"#
            );
            let raw = eval_js_with_result(app, &script, Duration::from_secs(4)).await?;
            let part: String = serde_json::from_str(&raw)
                .map_err(|_| "The WebView did not return a complete page snapshot".to_string())?;
            let bytes = STANDARD.decode(part).map_err(|_| "Invalid page snapshot encoding")?;
            if bytes.len() != end - offset {
                return Err("The WebView returned an incomplete page snapshot".into());
            }
            html.extend(bytes);
        }
        String::from_utf8(html).map_err(|_| "Invalid page snapshot text".to_string())
    }).await.map_err(|_| "Timed out reading the external page snapshot".to_string())??;
    if current_url(app).await.as_deref() != Some(start.url.as_str()) {
        return Err("The external page changed during the snapshot".into());
    }
    Ok(PageSnapshot { url: start.url, html })
}

#[cfg(target_os = "android")]
async fn read_page_snapshot(app: &AppHandle) -> Result<PageSnapshot, String> {
    let script = r#"(() => ({ url: location.href, html: document.documentElement.outerHTML }))()"#;
    let raw = eval_js_with_result(app, script, Duration::from_secs(10)).await?;
    serde_json::from_str(&raw)
        .or_else(|_| serde_json::from_str::<String>(&raw).and_then(|inner| serde_json::from_str(&inner)))
        .map_err(|_| "The external reader did not return a complete page snapshot".to_string())
}

pub async fn snapshot_html(app: &AppHandle) -> Result<(String, String), String> {
    let snapshot = read_page_snapshot(app).await?;
    Ok((snapshot.url, snapshot.html))
}

#[cfg(target_os = "android")]
pub use tauri_plugin_external_webview::go_back as back;
