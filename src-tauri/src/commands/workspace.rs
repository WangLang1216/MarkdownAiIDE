//! 工作区相关 Tauri commands：目录管理、文件树、搜索与文件操作。

use crate::commands::documents::{open_document_for_state, persist_open_files};
use crate::commands::{open_folder_in_file_manager, pick_folder, reveal_in_file_manager, to_value};
use crate::error::{AppError, AppResult};
use crate::events::{emit, EVENT_SETTINGS_CHANGED, EVENT_WORKSPACE_CHANGED};
use crate::state::AppState;
use crate::utils::{normalize_path, path_exists, to_posix};
use crate::workspace::WorkspaceInfo;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, State};

fn persist_workspace_roots(state: &AppState) {
    let (roots, active) = {
        let workspace = state.workspace.lock().unwrap();
        (
            workspace
                .list_roots()
                .into_iter()
                .map(|root| root.root_path)
                .collect::<Vec<_>>(),
            workspace
                .get_current()
                .map(|root| root.root_path)
                .unwrap_or_default(),
        )
    };
    state
        .settings
        .lock()
        .unwrap()
        .set_workspace_roots(roots, &active);
}

fn broadcast_workspace(state: &AppState, workspace_id: &str, reason: &str) {
    let _ = emit(
        &state.app,
        EVENT_WORKSPACE_CHANGED,
        json!({ "workspaceId": workspace_id, "reason": reason, "relativePath": "" }),
    );
}

fn broadcast_settings(state: &AppState) {
    let settings = state.settings.lock().unwrap().get();
    let _ = emit(&state.app, EVENT_SETTINGS_CHANGED, settings);
}

fn open_workspace_internal(state: &AppState, path: &Path) -> AppResult<WorkspaceInfo> {
    let info = state.workspace.lock().unwrap().open(path)?;
    state
        .settings
        .lock()
        .unwrap()
        .remember_workspace(&info.root_path);
    persist_workspace_roots(state);
    broadcast_workspace(state, &info.workspace_id, "reset");
    broadcast_settings(state);
    Ok(info)
}

fn add_root_internal(state: &AppState, path: &Path) -> AppResult<WorkspaceInfo> {
    let info = {
        let mut workspace = state.workspace.lock().unwrap();
        let info = workspace.add_root(path)?;
        workspace.activate_root(&info.workspace_id);
        info
    };
    state
        .settings
        .lock()
        .unwrap()
        .remember_workspace(&info.root_path);
    persist_workspace_roots(state);
    broadcast_workspace(state, &info.workspace_id, "reset");
    broadcast_settings(state);
    Ok(info)
}

#[tauri::command]
pub async fn workspace_current(state: State<'_, AppState>) -> AppResult<Option<WorkspaceInfo>> {
    Ok(state.workspace.lock().unwrap().get_current())
}

#[tauri::command]
pub async fn workspace_roots(state: State<'_, AppState>) -> AppResult<Vec<WorkspaceInfo>> {
    Ok(state.workspace.lock().unwrap().list_roots())
}

#[tauri::command]
pub async fn workspace_open_dialog(
    app: AppHandle,
    state: State<'_, AppState>,
) -> AppResult<Option<WorkspaceInfo>> {
    let Some(path) = pick_folder(&app, "打开工作区").await else {
        return Ok(None);
    };
    Ok(Some(open_workspace_internal(state.inner(), &path)?))
}

#[tauri::command]
pub async fn workspace_add_dialog(
    app: AppHandle,
    state: State<'_, AppState>,
) -> AppResult<Option<WorkspaceInfo>> {
    let Some(path) = pick_folder(&app, "添加工作目录").await else {
        return Ok(None);
    };
    Ok(Some(add_root_internal(state.inner(), &path)?))
}

#[tauri::command]
pub async fn workspace_add_root(
    state: State<'_, AppState>,
    path: String,
) -> AppResult<WorkspaceInfo> {
    let value = PathBuf::from(&path);
    if !value.is_absolute() {
        return Err(AppError::invalid_input("请提供目录的绝对路径。"));
    }
    add_root_internal(state.inner(), &value)
}

#[tauri::command]
pub async fn workspace_remove_root(
    state: State<'_, AppState>,
    workspace_id: String,
) -> AppResult<Vec<WorkspaceInfo>> {
    let roots = state.workspace.lock().unwrap().remove_root(&workspace_id);
    persist_workspace_roots(state.inner());
    let current_id = state
        .workspace
        .lock()
        .unwrap()
        .get_current()
        .map(|root| root.workspace_id)
        .unwrap_or_default();
    broadcast_workspace(state.inner(), &current_id, "reset");
    Ok(roots)
}

#[tauri::command]
pub async fn workspace_activate_root(
    state: State<'_, AppState>,
    workspace_id: String,
) -> AppResult<Option<WorkspaceInfo>> {
    let info = state.workspace.lock().unwrap().activate_root(&workspace_id);
    if info.is_some() {
        persist_workspace_roots(state.inner());
    }
    Ok(info)
}

#[tauri::command]
pub async fn workspace_open_path(
    state: State<'_, AppState>,
    path: String,
) -> AppResult<WorkspaceInfo> {
    let value = normalize_path(Path::new(&path));
    let allowed = state
        .settings
        .lock()
        .unwrap()
        .get()
        .pointer("/recentWorkspaces")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter().filter_map(Value::as_str).any(|item| {
                let left = normalize_path(Path::new(item));
                if cfg!(windows) {
                    left.to_string_lossy()
                        .eq_ignore_ascii_case(&value.to_string_lossy())
                } else {
                    left == value
                }
            })
        })
        .unwrap_or(false);
    if !allowed {
        return Err(AppError::out_of_scope("请通过目录选择器打开新的工作区。"));
    }
    open_workspace_internal(state.inner(), &value)
}

#[tauri::command]
pub async fn workspace_tree(state: State<'_, AppState>) -> AppResult<Value> {
    let workspace = state.workspace.lock().unwrap();
    if workspace.list_roots().is_empty() {
        return Ok(Value::Null);
    }
    to_value(workspace.all_trees())
}

#[tauri::command]
pub async fn workspace_read_file(
    state: State<'_, AppState>,
    relative_path: String,
    workspace_id: Option<String>,
) -> AppResult<String> {
    state
        .workspace
        .lock()
        .unwrap()
        .read_text(&relative_path, workspace_id.as_deref())
}

#[tauri::command]
pub async fn workspace_create_file(state: State<'_, AppState>, input: Value) -> AppResult<Value> {
    let relative_path = input
        .get("relativePath")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::invalid_input("缺少相对路径。"))?;
    let content = input.get("content").and_then(Value::as_str).unwrap_or("");
    let workspace_id = input
        .get("workspaceId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let open = input.get("open").and_then(Value::as_bool).unwrap_or(true);
    let (created, root_path) = {
        let workspace = state.workspace.lock().unwrap();
        let created = workspace.create_file(relative_path, content, workspace_id.as_deref())?;
        let root = workspace.require_root(workspace_id.as_deref())?;
        (created, root.root_path)
    };
    let mut document = Value::Null;
    if open {
        let abs =
            PathBuf::from(&root_path).join(created.replace('/', std::path::MAIN_SEPARATOR_STR));
        let snapshot = open_document_for_state(state.inner(), &abs, true)?;
        persist_open_files(state.inner());
        document = to_value(snapshot)?;
    }
    Ok(json!({ "relativePath": created, "document": document }))
}

#[tauri::command]
pub async fn workspace_image_preview(
    state: State<'_, AppState>,
    relative_path: String,
    workspace_id: Option<String>,
) -> AppResult<Value> {
    to_value(
        state
            .workspace
            .lock()
            .unwrap()
            .image_preview(&relative_path, workspace_id.as_deref())?,
    )
}

#[tauri::command]
pub async fn workspace_create_folder(
    state: State<'_, AppState>,
    relative_path: String,
    workspace_id: Option<String>,
) -> AppResult<()> {
    state
        .workspace
        .lock()
        .unwrap()
        .create_folder(&relative_path, workspace_id.as_deref())
}

#[tauri::command]
pub async fn workspace_rename(
    state: State<'_, AppState>,
    from: String,
    to: String,
    workspace_id: Option<String>,
) -> AppResult<Value> {
    let (result, root_path, owner_id) = {
        let workspace = state.workspace.lock().unwrap();
        let result = workspace.rename(&from, &to, workspace_id.as_deref())?;
        let root = workspace.require_root(workspace_id.as_deref())?;
        (result, root.root_path, root.workspace_id)
    };
    state.documents.lock().unwrap().handle_renamed(
        Path::new(&root_path),
        Some(&owner_id),
        &from,
        &to,
    );
    broadcast_workspace(state.inner(), &owner_id, "reset");
    to_value(result)
}

#[tauri::command]
pub async fn workspace_move(
    state: State<'_, AppState>,
    from: String,
    to_dir: String,
    workspace_id: Option<String>,
) -> AppResult<Value> {
    let (result, root_path, owner_id) = {
        let workspace = state.workspace.lock().unwrap();
        let result = workspace.move_entry(&from, &to_dir, workspace_id.as_deref())?;
        let root = workspace.require_root(workspace_id.as_deref())?;
        (result, root.root_path, root.workspace_id)
    };
    if let Some(next) = result.relative_path.as_deref() {
        if next != from {
            state.documents.lock().unwrap().handle_renamed(
                Path::new(&root_path),
                Some(&owner_id),
                &from,
                next,
            );
        }
    }
    broadcast_workspace(state.inner(), &owner_id, "reset");
    to_value(result)
}

#[tauri::command]
pub async fn workspace_remove(
    state: State<'_, AppState>,
    relative_path: String,
    workspace_id: Option<String>,
) -> AppResult<Value> {
    let (result, owner_id) = {
        let workspace = state.workspace.lock().unwrap();
        let result = workspace.remove(&relative_path, workspace_id.as_deref())?;
        let root = workspace.require_root(workspace_id.as_deref())?;
        (result, root.workspace_id)
    };
    broadcast_workspace(state.inner(), &owner_id, "reset");
    to_value(result)
}

#[tauri::command]
pub async fn workspace_search(
    state: State<'_, AppState>,
    query: String,
    limit: Option<usize>,
    workspace_id: Option<String>,
) -> AppResult<Value> {
    to_value(state.workspace.lock().unwrap().search(
        &query,
        limit.unwrap_or(40),
        workspace_id.as_deref(),
    )?)
}

#[tauri::command]
pub async fn workspace_reveal(
    state: State<'_, AppState>,
    relative_path: String,
    workspace_id: Option<String>,
) -> AppResult<()> {
    let abs = state
        .workspace
        .lock()
        .unwrap()
        .resolve_existing(&relative_path, workspace_id.as_deref())?;
    reveal_in_file_manager(&abs);
    Ok(())
}

#[tauri::command]
pub async fn workspace_open_folder(
    state: State<'_, AppState>,
    relative_path: String,
    workspace_id: Option<String>,
) -> AppResult<()> {
    let abs = {
        let workspace = state.workspace.lock().unwrap();
        if relative_path.trim().is_empty() {
            PathBuf::from(workspace.require_root(workspace_id.as_deref())?.root_path)
        } else {
            workspace.resolve_existing(&relative_path, workspace_id.as_deref())?
        }
    };
    let metadata =
        std::fs::metadata(&abs).map_err(|_| AppError::invalid_input("目标不是目录。"))?;
    if !metadata.is_dir() {
        return Err(AppError::invalid_input("目标不是目录。"));
    }
    if !open_folder_in_file_manager(&abs) {
        return Err(AppError::not_found("无法打开目录。"));
    }
    Ok(())
}

#[tauri::command]
pub async fn workspace_recent(state: State<'_, AppState>) -> AppResult<Value> {
    let list = state
        .settings
        .lock()
        .unwrap()
        .get()
        .pointer("/recentWorkspaces")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mapped = list
        .into_iter()
        .filter_map(|item| item.as_str().map(str::to_string))
        .map(|path| {
            let title = Path::new(&path)
                .file_name()
                .map(|value| value.to_string_lossy().to_string())
                .unwrap_or_else(|| path.clone());
            json!({ "path": path, "title": title, "openedAt": 0 })
        })
        .collect::<Vec<_>>();
    Ok(Value::Array(mapped))
}

/// 工作区条目移动后的路径辅助（供导入/测试使用）。
#[allow(dead_code)]
pub(crate) fn relative_to(root: &Path, target: &Path) -> String {
    to_posix(&target.strip_prefix(root).unwrap_or(target).to_path_buf())
}

#[allow(dead_code)]
fn path_is_file(path: &Path) -> bool {
    path_exists(path) && path.is_file()
}
