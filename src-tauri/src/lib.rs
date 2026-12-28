//! 小彭友 Tauri 2 主进程入口。
//!
//! 路线 A：用 Rust 重写 Electron 主进程，保留 `src/renderer` 的 Vue 3 + CodeMirror 6 前端。
//! 渲染端通过 `src/renderer/lib/tauriApi.ts` 将原 `window.api` 调用适配到本模块注册的 commands 与事件。

mod agent;
mod attachments;
mod bridge;
mod changes;
mod commands;
mod documents;
mod error;
mod events;
mod exports;
mod fileicon;
mod markdown;
mod migration;
mod paths;
mod prediction;
mod providers;
mod references;
mod runtime;
mod secrets;
mod settings;
mod state;
mod styles;
mod themes;
mod updater;
mod utils;
mod watcher;
mod web;
mod workspace;

use crate::commands::documents::open_document_for_state;
use crate::paths::AppPaths;
use crate::state::AppState;
use std::fs;
use std::path::{Path, PathBuf};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};
use tauri_plugin_opener::OpenerExt;

const DEMO_SAMPLE: &str = r#"# 让想法，自然成文

一个安静的空间，装下你所有的灵感。

## 从一段文字开始

好的工具应该隐于幕后，让你专注于内容本身。
在小彭友，Markdown 的简洁与所见即所得的直觉相遇，
写下的每个字，都以它应有的样子呈现。

> 少一点打扰，多一点心流。让写作回归写作。

## 为你的写作，留一点空间

- 自然书写：输入 Markdown，即刻看到排版结果
- 灵活组织：拖入元素，让复杂内容变得有条理
- AI 相伴：需要时展开，不需要时安静收起

## 保持简单，保持专注

所有文稿都保存在本地。每个想法，都属于你。
"#;

/// 判断命令行参数是否是可由本应用打开的 Markdown/文本文件。
fn resolve_launch_file(args: impl Iterator<Item = String>) -> Option<PathBuf> {
    const EXTENSIONS: &[&str] = &["md", "markdown", "mdx", "txt"];
    for raw in args.skip(1) {
        if raw.is_empty() || raw.starts_with('-') || raw == "." {
            continue;
        }
        let path = PathBuf::from(&raw);
        let extension = path
            .extension()
            .map(|value| value.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if !EXTENSIONS.contains(&extension.as_str()) {
            continue;
        }
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

/// 准备示例工作区：只在文件不存在时写入，不覆盖用户内容。
fn ensure_demo_workspace(root: &Path) {
    let _ = fs::create_dir_all(root.join("产品设计"));
    let files = [
        (
            root.join("产品设计").join("让想法，自然成文.md"),
            DEMO_SAMPLE,
        ),
        (
            root.join("README.md"),
            "# 欢迎使用小彭友\n\n打开一个文稿，让想法自然成文。\n",
        ),
    ];
    for (path, content) in files {
        if !path.exists() {
            let _ = fs::write(path, content);
        }
    }
}

/// 启动时恢复工作区、示例目录与上次打开的文稿。
fn bootstrap(state: &AppState) {
    ensure_demo_workspace(&state.paths.demo_workspace);
    let (roots, active, restore_session, open_files, demo_dir) = {
        let settings = state.settings.lock().unwrap();
        (
            settings.workspace_roots(),
            settings.active_workspace_root(),
            settings
                .get()
                .pointer("/appBehavior/restoreSession")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true),
            settings.open_files(),
            settings.demo_workspace_dir(),
        )
    };
    let demo_root = if demo_dir.trim().is_empty() {
        state.paths.demo_workspace.clone()
    } else {
        PathBuf::from(demo_dir.trim())
    };
    let _ = fs::create_dir_all(&demo_root);
    {
        let mut workspace = state.workspace.lock().unwrap();
        let mut restored = 0usize;
        for root in &roots {
            if Path::new(root).is_dir() && workspace.add_root(Path::new(root)).is_ok() {
                restored += 1;
            }
        }
        if restored == 0 {
            let _ = workspace.add_root(&demo_root);
        } else if !active.is_empty() {
            workspace.activate_root_path(Path::new(&active));
        }
        let roots_now = workspace.list_roots();
        let active_now = workspace
            .get_current()
            .map(|root| root.root_path)
            .unwrap_or_default();
        drop(workspace);
        state.settings.lock().unwrap().set_workspace_roots(
            roots_now.into_iter().map(|root| root.root_path).collect(),
            &active_now,
        );
    }
    let mut restored_open = 0usize;
    if restore_session {
        for path in open_files {
            if !Path::new(&path).is_file() {
                continue;
            }
            if open_document_for_state(state, Path::new(&path), true).is_ok() {
                restored_open += 1;
            }
        }
    }
    if restored_open == 0 {
        let fallback = demo_root.join("产品设计").join("让想法，自然成文.md");
        if fallback.is_file() {
            let _ = open_document_for_state(state, &fallback, true);
        }
    }
}

/// 外部启动参数：暂存到启动队列，等待渲染进程就绪后投递。
fn queue_launch(app: &AppHandle, path: PathBuf) {
    let state = app.state::<AppState>();
    let ready = {
        let mut launch = state.launch.lock().unwrap();
        if !launch
            .paths
            .iter()
            .any(|item| item == &path.to_string_lossy())
        {
            launch.paths.push(path.to_string_lossy().to_string());
        }
        launch.ready
    };
    if ready {
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            commands::flush_launch(handle).await;
        });
    }
}

/// 创建系统托盘：显示主窗口、打开本地数据目录、退出应用。
fn setup_tray(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let show = MenuItem::with_id(app, "tray-show", "显示主窗口", true, None::<&str>)?;
    let open_data = MenuItem::with_id(app, "tray-data", "打开本地数据目录", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "tray-quit", "退出小彭友", true, None::<&str>)?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&show, &sep1, &open_data, &sep2, &quit])?;
    let mut builder = TrayIconBuilder::with_id("main-tray")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .tooltip("小彭友 · Markdown AI IDE")
        .on_menu_event(|app, event| match event.id().as_ref() {
            "tray-show" => commands::app::show_main_window(app),
            "tray-data" => {
                let state = app.state::<AppState>();
                let _ = app.opener().open_path(
                    state.paths.user_data.to_string_lossy().to_string(),
                    None::<&str>,
                );
            }
            "tray-quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                commands::app::show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 必须在创建窗口之前：此时 WebView2 尚未启动，才能安全迁移旧标识的本地数据
    migration::migrate_legacy_data();
    let launch_file = resolve_launch_file(std::env::args());
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            commands::app::show_main_window(app);
            if let Some(file) = resolve_launch_file(argv.into_iter()) {
                queue_launch(app, file);
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            let handle = app.handle().clone();
            let user_data = app
                .path()
                .app_data_dir()
                .map_err(|error| format!("无法定位应用数据目录：{error}"))?;
            let resource_dir = app.path().resource_dir().ok().filter(|dir| {
                dir.join("md-icons").exists()
                    || dir.join("icons").join("md-icons").exists()
                    || dir.join("resources").exists()
            });
            let mut paths = AppPaths::new(user_data, resource_dir.as_deref());
            let cache_setting = {
                let file = paths.settings_file.clone();
                fs::read_to_string(file)
                    .ok()
                    .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                    .and_then(|value| {
                        value
                            .pointer("/storage/cacheDir")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string)
                    })
                    .unwrap_or_default()
            };
            paths
                .ensure_directories()
                .map_err(|error| format!("创建应用数据目录失败：{error}"))?;
            if !cache_setting.trim().is_empty() {
                paths.configure_cache_dir(&cache_setting);
            }
            let state = AppState::new(handle.clone(), paths);
            bootstrap(&state);
            if let Some(file) = launch_file.clone() {
                state
                    .launch
                    .lock()
                    .unwrap()
                    .paths
                    .push(file.to_string_lossy().to_string());
            }
            app.manage(state);
            let _ = setup_tray(app.handle());
            // 启动时按设置校准一次资源管理器文稿图标：安装或升级后图标可能还是应用图标或旧路径
            {
                let icon_handle = app.handle().clone();
                let state = app.state::<AppState>();
                let icon_id = state
                    .settings
                    .lock()
                    .unwrap()
                    .get()
                    .pointer("/fileIcon/id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("page-markdown")
                    .to_string();
                let icon_paths = state.paths.clone();
                std::thread::spawn(move || {
                    let _ = crate::fileicon::apply(&icon_handle, &icon_paths, &icon_id);
                });
            }
            // 工作区监听与启动后静默检查更新（受 appBehavior.autoUpdate 控制）
            crate::watcher::start(app.handle().clone());
            {
                let updater = app.state::<AppState>().updater.clone();
                let handle_auto = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                    let auto = handle_auto
                        .state::<AppState>()
                        .settings
                        .lock()
                        .unwrap()
                        .get()
                        .pointer("/appBehavior/autoUpdate")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(true);
                    if auto {
                        let _ = updater.check(&handle_auto).await;
                    }
                });
            }
            if let Some(window) = app.get_webview_window("main") {
                // 拦截系统关闭事件（Alt+F4 / 任务栏关闭），与自定义标题栏关闭共用设置
                let close_window = window.clone();
                let close_handle = app.handle().clone();
                window.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        let state = close_handle.state::<AppState>();
                        let action = state
                            .settings
                            .lock()
                            .unwrap()
                            .get()
                            .pointer("/appBehavior/closeAction")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("ask")
                            .to_string();
                        match action.as_str() {
                            "quit" => close_handle.exit(0),
                            "tray" => {
                                let _ = close_window.hide();
                            }
                            _ => {
                                let _ = crate::events::emit(
                                    &close_handle,
                                    crate::events::EVENT_CLOSE_REQUESTED,
                                    serde_json::Value::Null,
                                );
                            }
                        }
                    }
                });
                let _ = window.show();
                let _ = window.set_focus();
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app::app_info,
            commands::app::app_open_external,
            commands::app::app_window_control,
            commands::app::app_open_user_data,
            commands::app::app_choose_directory,
            commands::app::app_read_clipboard_text,
            commands::app::app_write_clipboard_text,
            commands::app::app_write_clipboard_rich,
            commands::app::app_write_clipboard_image,
            commands::app::app_apply_file_icon,
            commands::app::app_resolve_close,
            commands::app::app_renderer_ready,
            commands::app::update_state,
            commands::app::update_check,
            commands::app::update_download,
            commands::app::update_install,
            commands::app::bridge_respond,
            commands::app::system_now,
            commands::documents::documents_open_dialog,
            commands::documents::documents_open_path,
            commands::documents::documents_open_dropped,
            commands::documents::documents_new,
            commands::documents::documents_snapshot,
            commands::documents::documents_update,
            commands::documents::documents_save,
            commands::documents::documents_save_as,
            commands::documents::documents_close,
            commands::documents::documents_list_open,
            commands::documents::documents_reorder_open,
            commands::documents::documents_recent,
            commands::documents::documents_resolve_conflict,
            commands::documents::documents_recovery_list,
            commands::documents::documents_recovery_restore,
            commands::documents::documents_recovery_discard,
            commands::documents::documents_inline_images,
            commands::documents::documents_pick_image,
            commands::documents::documents_pick_image_data,
            commands::documents::documents_save_image,
            commands::workspace::workspace_current,
            commands::workspace::workspace_roots,
            commands::workspace::workspace_open_dialog,
            commands::workspace::workspace_add_dialog,
            commands::workspace::workspace_add_root,
            commands::workspace::workspace_remove_root,
            commands::workspace::workspace_activate_root,
            commands::workspace::workspace_open_path,
            commands::workspace::workspace_tree,
            commands::workspace::workspace_read_file,
            commands::workspace::workspace_create_file,
            commands::workspace::workspace_image_preview,
            commands::workspace::workspace_create_folder,
            commands::workspace::workspace_rename,
            commands::workspace::workspace_move,
            commands::workspace::workspace_remove,
            commands::workspace::workspace_search,
            commands::workspace::workspace_reveal,
            commands::workspace::workspace_open_folder,
            commands::workspace::workspace_recent,
            commands::settings::settings_get,
            commands::settings::settings_update,
            commands::settings::settings_reset,
            commands::settings::providers_list,
            commands::settings::providers_save,
            commands::settings::providers_remove,
            commands::settings::providers_test,
            commands::settings::providers_set_default,
            commands::settings::web_status,
            commands::settings::web_save_secret,
            commands::settings::web_clear_secret,
            commands::settings::web_test,
            commands::settings::styles_list,
            commands::settings::styles_save,
            commands::settings::styles_remove,
            commands::settings::themes_list,
            commands::settings::themes_activate,
            commands::ai::agent_start,
            commands::ai::agent_cancel,
            commands::ai::agent_answer,
            commands::ai::agent_snapshot,
            commands::ai::agent_history,
            commands::ai::agent_delete_history,
            commands::ai::changes_review,
            commands::ai::changes_accept,
            commands::ai::changes_reject,
            commands::ai::changes_restore,
            commands::ai::changes_list,
            commands::ai::attachments_add_from_dialog,
            commands::ai::attachments_add_from_bytes,
            commands::ai::attachments_list,
            commands::ai::attachments_remove,
            commands::ai::attachments_data_url,
            commands::ai::references_add,
            commands::ai::references_add_file_dialog,
            commands::ai::references_add_from_bytes,
            commands::ai::references_list,
            commands::ai::references_remove,
            commands::ai::references_preview,
            commands::ai::references_preview_pdf,
            commands::ai::references_set_roles,
            commands::ai::prediction_request,
            commands::ai::prediction_cancel,
            commands::exports::exports_save_html,
            commands::exports::exports_save_markdown,
            commands::exports::exports_save_markdown_bundle,
            commands::exports::exports_save_markdown_inline,
            commands::exports::exports_save_pdf,
            commands::exports::exports_pandoc_status,
            commands::exports::exports_pandoc_convert,
        ])
        .run(tauri::generate_context!())
        .expect("启动小彭友 Tauri 主进程失败");
}

/// 单元测试入口：验证纯逻辑模块。
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_file_picks_first_markdown_argument() {
        let dir = std::env::temp_dir().join(utils::new_id("moye-launch"));
        fs::create_dir_all(&dir).unwrap();
        let md = dir.join("笔记.md");
        fs::write(&md, "# hello").unwrap();
        let args = vec![
            "小彭友.exe".to_string(),
            "--inspect".to_string(),
            md.to_string_lossy().to_string(),
        ];
        assert_eq!(resolve_launch_file(args.into_iter()), Some(md.clone()));
        let _ = fs::remove_dir_all(dir);
    }
}
