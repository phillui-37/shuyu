use tauri::{plugin::TauriPlugin, Runtime};

#[cfg(desktop)]
mod desktop {
    use tauri::{
        plugin::{Builder, TauriPlugin},
        Runtime,
    };

    #[tauri::command]
    async fn open(url: String, header_height_logical: Option<f64>) -> Result<String, String> {
        let _ = header_height_logical;
        Ok(url)
    }

    #[tauri::command]
    async fn set_visible(visible: bool, header_height_logical: Option<f64>) -> Result<(), String> {
        let _ = (visible, header_height_logical);
        Ok(())
    }

    #[tauri::command]
    async fn close() -> Result<(), String> {
        Ok(())
    }

    #[tauri::command]
    async fn eval_js(script: String) -> Result<String, String> {
        let _ = script;
        Err("Desktop WebView is managed by the application shell".into())
    }

    #[tauri::command]
    async fn go_back() -> Result<super::BackResult, String> {
        Ok(super::BackResult { handled: false })
    }

    #[tauri::command]
    async fn notify_back_unhandled() -> Result<(), String> {
        Ok(())
    }

    #[tauri::command]
    async fn set_reading_mode(reading: bool) -> Result<(), String> {
        let _ = reading;
        Ok(())
    }

    #[tauri::command]
    async fn take_pending_open_file() -> Result<Option<super::PendingOpenFile>, String> {
        Ok(None)
    }

    pub fn init<R: Runtime>() -> TauriPlugin<R> {
        Builder::new("external-webview")
            .invoke_handler(tauri::generate_handler![open, set_visible, close, eval_js, go_back, notify_back_unhandled, set_reading_mode, take_pending_open_file])
            .build()
    }
}

#[cfg(target_os = "android")]
pub struct AndroidPlugin<R: Runtime>(pub tauri::plugin::PluginHandle<R>);

#[cfg(target_os = "android")]
mod android {
    use super::*;
    use serde::Deserialize;
    use tauri::{AppHandle, Manager};

    #[derive(Deserialize)]
    struct ValueResp {
        value: Option<String>,
    }

    #[tauri::command]
    async fn open<R: Runtime>(
        app: AppHandle<R>,
        url: String,
        header_height_logical: Option<f64>,
    ) -> Result<String, String> {
        let resp: ValueResp = app
            .state::<AndroidPlugin<R>>()
            .0
            .run_mobile_plugin_async(
                "open",
                serde_json::json!({
                    "url": url,
                    "headerHeightLogical": header_height_logical.unwrap_or(48.0)
                }),
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok(resp.value.unwrap_or(url))
    }

    #[tauri::command]
    async fn set_visible<R: Runtime>(
        app: AppHandle<R>,
        visible: bool,
        header_height_logical: Option<f64>,
    ) -> Result<(), String> {
        let _: serde_json::Value = app
            .state::<AndroidPlugin<R>>()
            .0
            .run_mobile_plugin_async(
                "setVisible",
                serde_json::json!({
                    "visible": visible,
                    "headerHeightLogical": header_height_logical.unwrap_or(48.0)
                }),
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    #[tauri::command]
    async fn close<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
        let _: serde_json::Value = app
            .state::<AndroidPlugin<R>>()
            .0
            .run_mobile_plugin_async("close", ())
            .await
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    #[tauri::command]
    async fn eval_js<R: Runtime>(app: AppHandle<R>, script: String) -> Result<String, String> {
        let resp: ValueResp = app
            .state::<AndroidPlugin<R>>()
            .0
            .run_mobile_plugin_async("evalJs", serde_json::json!({ "script": script }))
            .await
            .map_err(|error| error.to_string())?;
        Ok(resp.value.unwrap_or_else(|| "null".into()))
    }

    #[tauri::command]
    async fn go_back<R: Runtime>(app: AppHandle<R>) -> Result<BackResult, String> {
        super::go_back(&app).await
    }

    #[tauri::command]
    async fn notify_back_unhandled<R: Runtime>(
        app: AppHandle<R>,
        request_id: u32,
        handled: bool,
        accepted: Option<bool>,
    ) -> Result<(), String> {
        super::notify_back_unhandled(&app, request_id, handled, accepted.unwrap_or_default()).await
    }

    #[tauri::command]
    async fn set_reading_mode<R: Runtime>(app: AppHandle<R>, reading: bool) -> Result<(), String> {
        super::set_reading_mode(&app, reading).await
    }

    pub fn init<R: Runtime>() -> TauriPlugin<R> {
        tauri::plugin::Builder::new("external-webview")
            .invoke_handler(tauri::generate_handler![open, set_visible, close, eval_js, go_back, notify_back_unhandled, set_reading_mode])
            .setup(|app, api| {
                let handle = api.register_android_plugin(
                    "xyz.kgyproduction.shuyu.externalwebview",
                    "ExternalWebViewPlugin",
                )?;
                app.manage(AndroidPlugin(handle));
                Ok(())
            })
            .build()
    }
}

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    #[cfg(desktop)]
    {
        desktop::init()
    }
    #[cfg(target_os = "android")]
    {
        android::init()
    }
    #[cfg(not(any(desktop, target_os = "android")))]
    {
        tauri::plugin::Builder::new("external-webview").build()
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct BackResult {
    pub handled: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingOpenFile {
    pub path: String,
    pub file_name: String,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BatteryStatusPayload {
    pub level_percent: Option<u8>,
    pub charging: Option<bool>,
}

#[cfg(target_os = "android")]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPendingOpenFile {
    path: Option<String>,
    file_name: Option<String>,
}

#[cfg(target_os = "android")]
pub async fn go_back<R: Runtime>(app: &tauri::AppHandle<R>) -> Result<BackResult, String> {
    use tauri::Manager as _;
    app.state::<AndroidPlugin<R>>().0.run_mobile_plugin_async("goBack", ())
        .await.map_err(|error| error.to_string())
}

#[cfg(target_os = "android")]
pub async fn notify_back_unhandled<R: Runtime>(
    app: &tauri::AppHandle<R>, request_id: u32, handled: bool, accepted: bool,
) -> Result<(), String> {
    use tauri::Manager as _;
    let _: serde_json::Value = app.state::<AndroidPlugin<R>>().0.run_mobile_plugin_async(
        "notifyBackUnhandled", serde_json::json!({ "requestId": request_id, "handled": handled, "accepted": accepted }),
    ).await.map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(target_os = "android")]
pub async fn set_reading_mode<R: Runtime>(
    app: &tauri::AppHandle<R>, reading: bool,
) -> Result<(), String> {
    use tauri::Manager as _;
    let _: serde_json::Value = app.state::<AndroidPlugin<R>>().0.run_mobile_plugin_async(
        "setReadingMode", serde_json::json!({ "reading": reading }),
    ).await.map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(target_os = "android")]
pub async fn open_external_url<R: Runtime>(
    app: &tauri::AppHandle<R>, url: &str,
) -> Result<(), String> {
    use tauri::Manager as _;
    let _: serde_json::Value = app.state::<AndroidPlugin<R>>().0.run_mobile_plugin_async(
        "openExternalUrl", serde_json::json!({ "url": url }),
    ).await.map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(target_os = "android")]
pub async fn take_pending_open_file<R: Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<Option<PendingOpenFile>, String> {
    use tauri::Manager as _;
    let raw: RawPendingOpenFile = app
        .state::<AndroidPlugin<R>>()
        .0
        .run_mobile_plugin_async("takePendingOpenFile", ())
        .await
        .map_err(|error| error.to_string())?;
    Ok(match (raw.path, raw.file_name) {
        (Some(path), Some(file_name)) if !path.trim().is_empty() => {
            Some(PendingOpenFile { path, file_name })
        }
        _ => None,
    })
}

#[cfg(target_os = "android")]
pub async fn get_battery_status<R: Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<BatteryStatusPayload, String> {
    use tauri::Manager as _;
    app.state::<AndroidPlugin<R>>()
        .0
        .run_mobile_plugin_async("getBatteryStatus", ())
        .await
        .map_err(|error| error.to_string())
}
