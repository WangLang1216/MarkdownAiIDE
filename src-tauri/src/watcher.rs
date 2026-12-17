//! 工作区文件监听：按工作区根目录递归监听并由后台定时同步根目录列表。
//!
//! 文件系统事件经过节流后广播 `workspace-changed`，并顺带检查已打开文稿的磁盘变化：
//! 无本地修改时自动重载并广播 `document-changed`，有冲突时广播 `document-conflict`。

use crate::events::{
    emit, EVENT_DOCUMENT_CHANGED, EVENT_DOCUMENT_CONFLICT, EVENT_WORKSPACE_CHANGED,
};
use crate::state::AppState;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

/// 每个工作区最近一次处理事件的时间，避免一次保存触发风暴。
fn throttle() -> &'static Mutex<HashMap<String, Instant>> {
    static MAP: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn should_process(workspace_id: &str) -> bool {
    let mut map = throttle().lock().unwrap();
    let now = Instant::now();
    match map.get(workspace_id) {
        Some(last) if now.duration_since(*last) < Duration::from_millis(280) => false,
        _ => {
            map.insert(workspace_id.to_string(), now);
            true
        }
    }
}

/// 在后台线程中处理一次文件系统变化：防抖广播并检查文稿外部变更。
fn handle_fs_event(app: AppHandle, workspace_id: String, path: PathBuf) {
    if !should_process(&workspace_id) {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        let relative = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string());
        let _ = emit(
            &app,
            EVENT_WORKSPACE_CHANGED,
            json!({
                "workspaceId": workspace_id,
                "reason": "change",
                "relativePath": relative
            }),
        );
        check_open_documents(&app);
    });
}

/// 检查所有已打开文稿的磁盘变化并广播对应事件。
pub fn check_open_documents(app: &AppHandle) {
    let state = app.state::<AppState>();
    let open_ids: Vec<String> = state
        .documents
        .lock()
        .unwrap()
        .list_open()
        .into_iter()
        .map(|snapshot| snapshot.document_id)
        .collect();
    for document_id in open_ids {
        let before = state
            .documents
            .lock()
            .unwrap()
            .snapshot(&document_id)
            .ok()
            .map(|snapshot| snapshot.revision);
        let conflict = state.documents.lock().unwrap().check_external(&document_id);
        if let Some(conflict) = conflict {
            if let Ok(value) = serde_json::to_value(&conflict) {
                let _ = emit(app, EVENT_DOCUMENT_CONFLICT, json!({ "conflict": value }));
            }
            continue;
        }
        let after = state.documents.lock().unwrap().snapshot(&document_id).ok();
        if let Some(snapshot) = after {
            if before.is_some() && Some(snapshot.revision) != before {
                if let Ok(value) = serde_json::to_value(&snapshot) {
                    let _ = emit(
                        app,
                        EVENT_DOCUMENT_CHANGED,
                        json!({ "snapshot": value, "origin": "external" }),
                    );
                }
            }
        }
    }
}

/// 启动监听后台任务：每 1.5 秒对齐工作区根目录并重建监听句柄。
pub fn start(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut watched: Vec<String> = Vec::new();
        let mut watchers: Vec<RecommendedWatcher> = Vec::new();
        loop {
            let roots = {
                let state = app.state::<AppState>();
                let workspace = state.workspace.lock().unwrap();
                workspace
                    .list_roots()
                    .into_iter()
                    .map(|info| (info.workspace_id, info.root_path))
                    .collect::<Vec<_>>()
            };
            let keys: Vec<String> = roots
                .iter()
                .map(|(id, path)| format!("{id}|{path}"))
                .collect();
            if keys != watched {
                watched = keys;
                watchers.clear();
                for (workspace_id, root_path) in roots {
                    let app_clone = app.clone();
                    let workspace_id_clone = workspace_id.clone();
                    let result =
                        notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                            if let Ok(event) = event {
                                let relevant = matches!(
                                    event.kind,
                                    EventKind::Create(_)
                                        | EventKind::Modify(_)
                                        | EventKind::Remove(_)
                                );
                                if !relevant {
                                    return;
                                }
                                for path in event.paths {
                                    handle_fs_event(
                                        app_clone.clone(),
                                        workspace_id_clone.clone(),
                                        path,
                                    );
                                }
                            }
                        });
                    if let Ok(mut watcher) = result {
                        if watcher
                            .watch(std::path::Path::new(&root_path), RecursiveMode::Recursive)
                            .is_ok()
                        {
                            watchers.push(watcher);
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
    });
}
