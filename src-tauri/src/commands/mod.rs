//! Tauri commands 模块入口与公共对话框/启动队列辅助。

pub mod ai;
pub mod app;
pub mod documents;
pub mod exports;
pub mod settings;
pub mod workspace;

use crate::documents::DocumentSnapshot;
use crate::events::{emit, EVENT_DOCUMENT_OPENED};
use crate::state::AppState;
use serde_json::Value;
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;

/// 打开文件/文件夹选择框并等待用户结果。
pub(crate) async fn pick_files(
    app: &AppHandle,
    title: &str,
    filters: Vec<(String, Vec<String>)>,
) -> Option<Vec<PathBuf>> {
    let mut builder = app.dialog().file().set_title(title);
    for (name, extensions) in filters {
        let refs = extensions.iter().map(String::as_str).collect::<Vec<_>>();
        builder = builder.add_filter(name, &refs);
    }
    let (sender, receiver) = oneshot::channel();
    builder.pick_files(move |paths| {
        let _ = sender.send(paths);
    });
    let paths = receiver.await.ok().flatten()?;
    Some(
        paths
            .into_iter()
            .map(|path| PathBuf::from(path.to_string()))
            .collect(),
    )
}

/// 选择单个文件。
pub(crate) async fn pick_file(
    app: &AppHandle,
    title: &str,
    filters: Vec<(String, Vec<String>)>,
) -> Option<PathBuf> {
    let mut builder = app.dialog().file().set_title(title);
    for (name, extensions) in filters {
        let refs = extensions.iter().map(String::as_str).collect::<Vec<_>>();
        builder = builder.add_filter(name, &refs);
    }
    let (sender, receiver) = oneshot::channel();
    builder.pick_file(move |path| {
        let _ = sender.send(path);
    });
    receiver
        .await
        .ok()
        .flatten()
        .map(|path| PathBuf::from(path.to_string()))
}

/// 选择文件夹。
pub(crate) async fn pick_folder(app: &AppHandle, title: &str) -> Option<PathBuf> {
    let (sender, receiver) = oneshot::channel();
    app.dialog()
        .file()
        .set_title(title)
        .pick_folder(move |path| {
            let _ = sender.send(path);
        });
    receiver
        .await
        .ok()
        .flatten()
        .map(|path| PathBuf::from(path.to_string()))
}

/// 选择保存路径。
pub(crate) async fn save_file(
    app: &AppHandle,
    title: &str,
    suggested_name: &str,
    filters: Vec<(String, Vec<String>)>,
) -> Option<PathBuf> {
    let mut builder = app
        .dialog()
        .file()
        .set_title(title)
        .set_file_name(suggested_name);
    for (name, extensions) in filters {
        let refs = extensions.iter().map(String::as_str).collect::<Vec<_>>();
        builder = builder.add_filter(name, &refs);
    }
    let (sender, receiver) = oneshot::channel();
    builder.save_file(move |path| {
        let _ = sender.send(path);
    });
    receiver
        .await
        .ok()
        .flatten()
        .map(|path| PathBuf::from(path.to_string()))
}

/// 把路径写入文件管理器选中（Windows 使用 explorer /select）。
pub(crate) fn reveal_in_file_manager(target: &std::path::Path) {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", target.to_string_lossy()))
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("-R")
            .arg(target)
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(parent) = target.parent() {
            let _ = std::process::Command::new("xdg-open").arg(parent).spawn();
        }
    }
}

/// 用系统文件管理器打开目录。
pub(crate) fn open_folder_in_file_manager(target: &std::path::Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer.exe")
            .arg(target)
            .spawn()
            .is_ok()
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(target)
            .spawn()
            .is_ok()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(target)
            .spawn()
            .is_ok()
    }
}

/// 渲染进程订阅完成或第二实例到达时投递排队的打开请求。
pub async fn flush_launch(app: AppHandle) {
    let state = app.state::<AppState>();
    let queued = {
        let mut launch = state.launch.lock().unwrap();
        if !launch.ready || launch.paths.is_empty() {
            return;
        }
        std::mem::take(&mut launch.paths)
    };
    for raw in queued {
        match documents::open_document_for_state(state.inner(), &PathBuf::from(&raw), true) {
            Ok(snapshot) => {
                let _ = emit(&app, EVENT_DOCUMENT_OPENED, snapshot);
            }
            Err(error) => {
                eprintln!("[launch] 打开外部文稿失败 {raw}: {error}");
            }
        }
    }
}

/// 广播文档变更事件到渲染端。
pub(crate) fn emit_document_changed(app: &AppHandle, snapshot: DocumentSnapshot, origin: &str) {
    let _ = app.emit(
        crate::events::EVENT_DOCUMENT_CHANGED,
        serde_json::json!({ "snapshot": snapshot, "origin": origin }),
    );
}

/// 序列化任意可序列化值为前端可消费的 JSON 值。
pub(crate) fn to_value<T: serde::Serialize>(value: T) -> Result<Value, crate::error::AppError> {
    serde_json::to_value(value).map_err(|error| {
        crate::error::AppError::new("UNKNOWN", "序列化响应失败。").with_details(error.to_string())
    })
}
