//! 应用级命令：窗口控制、系统能力、剪贴板、更新占位与编辑器桥响应。

use crate::error::{AppError, AppResult};
use crate::events::{emit, EVENT_CLOSE_REQUESTED};
use crate::exports;
use crate::fileicon;
use crate::state::AppState;
use crate::utils::now_millis;
use serde_json::{json, Value};
use std::sync::Arc;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_opener::OpenerExt;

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

/// 写入带 HTML 的富文本剪贴板，并附带纯文本回退。
#[tauri::command]
pub async fn app_write_clipboard_rich(
    app: AppHandle,
    html: String,
    text: String,
) -> AppResult<()> {
    let alt = if text.is_empty() { None } else { Some(text) };
    app.clipboard()
        .write_html(html, alt)
        .map_err(|error| {
            AppError::new("UNKNOWN", "写入剪贴板失败。").with_details(error.to_string())
        })
}

/// 写入图片到系统剪贴板：支持 data URL 与本地文件路径。
#[tauri::command]
pub async fn app_write_clipboard_image(app: AppHandle, src: String) -> AppResult<()> {
    let trimmed = src.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_input("图片地址不能为空。"));
    }
    let bytes: Vec<u8> = if let Some(rest) = trimmed.strip_prefix("data:") {
        let (meta, payload) = rest
            .split_once(',')
            .ok_or_else(|| AppError::invalid_input("图片 data URL 格式不正确。"))?;
        if meta.contains(";base64") {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD
                .decode(payload)
                .map_err(|error| {
                    AppError::invalid_input("图片 base64 解码失败。")
                        .with_details(error.to_string())
                })?
        } else {
            payload.as_bytes().to_vec()
        }
    } else {
        let path = std::path::Path::new(trimmed);
        if !path.is_file() {
            return Err(AppError::invalid_input("图片文件不存在。"));
        }
        std::fs::read(path).map_err(|error| {
            AppError::invalid_input("读取图片失败。").with_details(error.to_string())
        })?
    };
    if bytes.len() > 16 * 1024 * 1024 {
        return Err(AppError::invalid_input("图片超过 16MB 限制。"));
    }
    let image = tauri::image::Image::from_bytes(&bytes).map_err(|error| {
        AppError::invalid_input("无法解码图片（需要 PNG/JPEG 等受支持格式）。")
            .with_details(error.to_string())
    })?;
    app.clipboard().write_image(&image).map_err(|error| {
        AppError::new("UNKNOWN", "写入剪贴板图片失败。").with_details(error.to_string())
    })
}

/// 切换资源管理器 .md 图标：只改当前用户级 ProgID 默认图标。
#[tauri::command]
pub async fn app_apply_file_icon(state: State<'_, AppState>, id: String) -> AppResult<Value> {
    Ok(fileicon::apply(&state.app, &state.paths, &id))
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

/// 更新状态查询：返回当前更新流程快照。
#[tauri::command]
pub async fn update_state(state: State<'_, AppState>) -> AppResult<Value> {
    Ok(state.updater.snapshot())
}

/// 手动检查 GitHub 公开发行版。
#[tauri::command]
pub async fn update_check(state: State<'_, AppState>) -> AppResult<Value> {
    let updater = Arc::clone(&state.updater);
    let app = state.app.clone();
    Ok(updater.check(&app).await)
}

/// 下载更新安装包并广播进度。
#[tauri::command]
pub async fn update_download(state: State<'_, AppState>) -> AppResult<Value> {
    let updater = Arc::clone(&state.updater);
    let app = state.app.clone();
    Ok(updater.download(app).await)
}

/// 启动已下载的更新安装程序并退出应用。
#[tauri::command]
pub async fn update_install(state: State<'_, AppState>) -> AppResult<()> {
    state.updater.install(&state.app)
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
