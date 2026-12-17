//! 应用级命令：窗口控制、系统能力、剪贴板、更新占位与编辑器桥响应。

use crate::error::{AppError, AppResult};
use crate::events::{emit, EVENT_CLOSE_REQUESTED};
use crate::exports;
use crate::state::AppState;
use crate::utils::now_millis;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_opener::OpenerExt;

fn idle_update_state(message: &str) -> Value {
    json!({
        "phase": "idle",
        "release": null,
        "percent": 0,
        "message": message
    })
}

/// 返回应用与运行时信息。
#[tauri::command]
pub async fn app_info(state: State<'_, AppState>) -> AppResult<Value> {
    let workspace = state.workspace.lock().unwrap().get_current();
    let pandoc = exports::pandoc_status();
    Ok(json!({
        "version": state.app.package_info().version.to_string(),
        "electron": "—（Tauri 2 / Rust 主进程）",
        "chrome": "WebView2",
        "node": "—（Rust）",
        "platform": if cfg!(target_os = "windows") { "win32" } else if cfg!(target_os = "macos") { "darwin" } else { "linux" },
        "userDataPath": state.paths.user_data.to_string_lossy(),
        "workspace": workspace,
        "safeStorage": { "available": true, "backend": "系统凭据库 / 应用数据" },
        "pandoc": pandoc,
        "demoWorkspacePath": state.paths.demo_workspace.to_string_lossy()
    }))
}

/// 在系统默认浏览器打开链接，仅允许 http/https。
#[tauri::command]
pub async fn app_open_external(app: AppHandle, url: String) -> AppResult<()> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(AppError::invalid_input("只能打开 http 或 https 链接。"));
    }
    app.opener().open_url(url, None::<&str>).map_err(|error| {
        AppError::new("UNKNOWN", "无法打开外部链接。").with_details(error.to_string())
    })
}

/// 自定义标题栏窗口控制：最小化 / 最大化 / 关闭。
#[tauri::command]
pub async fn app_window_control(state: State<'_, AppState>, action: String) -> AppResult<()> {
    let window = state
        .app
        .get_webview_window("main")
        .ok_or_else(|| AppError::new("UNKNOWN", "主窗口不存在。"))?;
    match action.as_str() {
        "minimize" => {
            let _ = window.minimize();
        }
        "maximize" => {
            if window.is_maximized().unwrap_or(false) {
                let _ = window.unmaximize();
            } else {
                let _ = window.maximize();
            }
        }
        "close" => {
            let close_action = state
                .settings
                .lock()
                .unwrap()
                .get()
                .pointer("/appBehavior/closeAction")
                .and_then(Value::as_str)
                .unwrap_or("ask")
                .to_string();
            match close_action.as_str() {
                "quit" => {
                    state.app.exit(0);
                }
                "tray" => {
                    // 无托盘实现的精简分支：隐藏主窗口，第二实例再次打开时恢复。
                    let _ = window.hide();
                }
                _ => {
                    let _ = emit(&state.app, EVENT_CLOSE_REQUESTED, Value::Null);
                }
            }
        }
        _ => return Err(AppError::invalid_input("未知的窗口操作。")),
    }
    Ok(())
}

/// 在系统文件管理器中打开应用数据目录。
#[tauri::command]
pub async fn app_open_user_data(state: State<'_, AppState>) -> AppResult<()> {
    state
        .app
        .opener()
        .open_path(
            state.paths.user_data.to_string_lossy().to_string(),
            None::<&str>,
        )
        .map_err(|error| {
            AppError::new("UNKNOWN", "无法打开数据目录。").with_details(error.to_string())
        })
}

/// 弹出目录选择器。
#[tauri::command]
pub async fn app_choose_directory(app: AppHandle, title: String) -> AppResult<Option<String>> {
    Ok(super::pick_folder(&app, &title)
        .await
        .map(|path| path.to_string_lossy().to_string()))
}

/// 读取系统剪贴板文本。
#[tauri::command]
pub async fn app_read_clipboard_text(app: AppHandle) -> AppResult<String> {
    app.clipboard().read_text().map_err(|error| {
        AppError::new("UNKNOWN", "读取剪贴板失败。").with_details(error.to_string())
    })
}

/// 写入系统剪贴板文本。
#[tauri::command]
pub async fn app_write_clipboard_text(app: AppHandle, text: String) -> AppResult<()> {
    app.clipboard().write_text(text).map_err(|error| {
        AppError::new("UNKNOWN", "写入剪贴板失败。").with_details(error.to_string())
    })
}

/// 写入剪贴板图片：当前分支尚未接入图片解码，返回明确的能力缺失错误。
#[tauri::command]
pub async fn app_write_clipboard_image(_src: String) -> AppResult<()> {
    Err(AppError::new(
        "CAPABILITY_MISSING",
        "Tauri 分支暂未接入图片剪贴板，请先在 Electron 稳定版使用。",
    ))
}

/// 切换资源管理器 .md 图标：当前分支尚未接入注册表图标改写。
#[tauri::command]
pub async fn app_apply_file_icon(id: String) -> AppResult<Value> {
    if !matches!(
        id.as_str(),
        "page-markdown" | "page-lines" | "page-heading" | "badge-m" | "page-outline"
    ) {
        return Err(AppError::invalid_input("未知的文稿图标。"));
    }
    Ok(json!({
        "ok": false,
        "message": "Tauri 分支暂未接入资源管理器图标关联改写，保留当前系统关联图标。"
    }))
}

/// 关闭询问的最终选择：记住偏好并执行隐藏或退出。
#[tauri::command]
pub async fn app_resolve_close(
    state: State<'_, AppState>,
    action: String,
    remember: bool,
) -> AppResult<()> {
    let choice = if action == "tray" { "tray" } else { "quit" };
    if remember {
        let mut settings = state.settings.lock().unwrap();
        settings.update(&json!({ "appBehavior": { "closeAction": choice } }))?;
    }
    if choice == "tray" {
        if let Some(window) = state.app.get_webview_window("main") {
            let _ = window.hide();
        }
    } else {
        state.app.exit(0);
    }
    Ok(())
}

/// 渲染进程完成事件订阅：开始投递冷启动/第二实例排队的文稿。
#[tauri::command]
pub async fn app_renderer_ready(state: State<'_, AppState>) -> AppResult<()> {
    {
        let mut launch = state.launch.lock().unwrap();
        launch.ready = true;
    }
    let app = state.app.clone();
    tauri::async_runtime::spawn(async move {
        super::flush_launch(app).await;
    });
    Ok(())
}

/// 更新状态查询（当前分支未接入自动更新签名通道）。
#[tauri::command]
pub async fn update_state() -> AppResult<Value> {
    Ok(idle_update_state(
        "Tauri 分支尚未接入自动更新，请使用 Electron 稳定版接收更新。",
    ))
}

/// 手动检查更新。
#[tauri::command]
pub async fn update_check() -> AppResult<Value> {
    Ok(json!({
        "phase": "idle",
        "release": null,
        "percent": 0,
        "message": "Tauri 分支尚未接入自动更新，请手动从 GitHub Releases 下载。"
    }))
}

#[tauri::command]
pub async fn update_download() -> AppResult<Value> {
    Ok(idle_update_state("当前没有可下载的更新。"))
}

#[tauri::command]
pub async fn update_install() -> AppResult<()> {
    Err(AppError::new(
        "CAPABILITY_MISSING",
        "当前分支未接入自动安装更新。",
    ))
}

/// 接收渲染端回传的编辑器桥响应。
#[tauri::command]
pub fn bridge_respond(state: State<'_, AppState>, response: Value) -> bool {
    state.bridge.handle_response(&response)
}

/// 调试/诊断用：当前 Unix 毫秒时间戳。
#[tauri::command]
pub fn system_now() -> u64 {
    now_millis()
}

/// 恢复被隐藏的主窗口（单实例再次启动时调用）。
pub fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}
