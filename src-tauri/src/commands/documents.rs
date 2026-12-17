//! 文稿相关 Tauri commands：打开、同步、保存、冲突、草稿恢复与图片资产。

use crate::commands::{emit_document_changed, pick_file, pick_files, save_file, to_value};
use crate::documents::{pick_image_data, DocumentSnapshot, SaveOutcome};
use crate::error::{AppError, AppResult};
use crate::events::{emit, EVENT_DOCUMENT_CONFLICT};
use crate::state::AppState;
use crate::utils::normalize_path;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, State};

/// 根据工作区归属打开绝对路径文稿，并登记最近文件。
pub(crate) fn open_document_for_state(
    state: &AppState,
    raw_path: &Path,
    attached: bool,
) -> AppResult<DocumentSnapshot> {
    let resolved = normalize_path(raw_path);
    let owner = state.workspace.lock().unwrap().owner_for(&resolved);
    let snapshot = state
        .documents
        .lock()
        .unwrap()
        .open_path(&resolved, attached, owner)?;
    state
        .settings
        .lock()
        .unwrap()
        .remember_file(&resolved.to_string_lossy(), &snapshot.title);
    Ok(snapshot)
}

/// 把当前打开的文稿路径持久化到设置，供下次启动恢复。
pub(crate) fn persist_open_files(state: &AppState) {
    let paths = {
        let documents = state.documents.lock().unwrap();
        documents
            .list_open()
            .iter()
            .filter_map(|item| documents.get_abs_path(&item.document_id))
            .map(|path| path.to_string_lossy().to_string())
            .collect::<Vec<_>>()
    };
    state.settings.lock().unwrap().set_open_files(paths);
}

fn assets_folder(state: &AppState) -> String {
    state
        .settings
        .lock()
        .unwrap()
        .get()
        .pointer("/storage/assetsFolder")
        .and_then(Value::as_str)
        .unwrap_or("assets")
        .to_string()
}

fn same_path(a: &str, b: &Path) -> bool {
    let left = normalize_path(Path::new(a));
    let right = normalize_path(b);
    if cfg!(windows) {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    } else {
        left == right
    }
}

fn allow_document_path(state: &AppState, abs: &Path) -> bool {
    if state.workspace.lock().unwrap().find_root(abs).is_some() {
        return true;
    }
    let settings = state.settings.lock().unwrap();
    settings
        .recent_files()
        .iter()
        .filter_map(|entry| entry.get("path").and_then(Value::as_str))
        .any(|path| same_path(path, abs))
}

fn failed_result(snapshot: DocumentSnapshot, message: &str) -> Value {
    json!({
        "status": "failed",
        "snapshot": snapshot,
        "message": message
    })
}

async fn prompt_save_target(app: &AppHandle, suggested: &str) -> Option<PathBuf> {
    let name = if suggested.to_lowercase().ends_with(".md")
        || suggested.to_lowercase().ends_with(".txt")
    {
        suggested.to_string()
    } else {
        format!("{suggested}.md")
    };
    save_file(
        app,
        "另存为",
        &name,
        vec![
            ("Markdown".to_string(), vec!["md".to_string()]),
            ("纯文本".to_string(), vec!["txt".to_string()]),
        ],
    )
    .await
}

/// 打开文件选择器并逐个打开 Markdown/文本文件。
#[tauri::command]
pub async fn documents_open_dialog(
    app: AppHandle,
    state: State<'_, AppState>,
) -> AppResult<Vec<DocumentSnapshot>> {
    let Some(files) = pick_files(
        &app,
        "打开 Markdown 文档",
        vec![
            (
                "Markdown / 文本".to_string(),
                vec![
                    "md".to_string(),
                    "markdown".to_string(),
                    "mdx".to_string(),
                    "txt".to_string(),
                ],
            ),
            ("全部文件".to_string(), vec!["*".to_string()]),
        ],
    )
    .await
    else {
        return Ok(Vec::new());
    };
    let mut opened = Vec::new();
    for file in files.into_iter().take(8) {
        opened.push(open_document_for_state(state.inner(), &file, true)?);
    }
    if !opened.is_empty() {
        persist_open_files(state.inner());
    }
    Ok(opened)
}

/// 打开指定路径（相对路径按当前工作区解析）并校验授权范围。
#[tauri::command]
pub async fn documents_open_path(
    state: State<'_, AppState>,
    path: String,
) -> AppResult<DocumentSnapshot> {
    let raw = PathBuf::from(&path);
    let absolute = if raw.is_absolute() {
        normalize_path(&raw)
    } else {
        let current = state.workspace.lock().unwrap().get_current();
        match current {
            Some(root) => normalize_path(&Path::new(&root.root_path).join(&raw)),
            None => normalize_path(&raw),
        }
    };
    if !allow_document_path(state.inner(), &absolute) {
        return Err(AppError::out_of_scope(
            "只能打开工作区内或最近打开过的文件。",
        ));
    }
    let snapshot = open_document_for_state(state.inner(), &absolute, true)?;
    persist_open_files(state.inner());
    Ok(snapshot)
}

/// 打开用户从桌面拖入的文稿；属于显式授权，允许工作区外路径。
#[tauri::command]
pub async fn documents_open_dropped(
    state: State<'_, AppState>,
    path: String,
) -> AppResult<DocumentSnapshot> {
    let raw = PathBuf::from(&path);
    if !raw.is_absolute() {
        return Err(AppError::invalid_input("拖入的文件路径无效。"));
    }
    let snapshot = open_document_for_state(state.inner(), &raw, true)?;
    persist_open_files(state.inner());
    Ok(snapshot)
}

/// 新建文稿：支持在工作区指定相对路径创建，否则创建未落盘草稿。
#[tauri::command]
pub async fn documents_new(
    state: State<'_, AppState>,
    input: Value,
) -> AppResult<DocumentSnapshot> {
    let workspace_id = input
        .get("workspaceId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let relative_path = input
        .get("relativePath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let title = input
        .get("title")
        .and_then(Value::as_str)
        .map(str::to_string);
    let content = input
        .get("content")
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(relative) = relative_path {
        let (created, root_path) = {
            let workspace = state.workspace.lock().unwrap();
            let root = workspace.require_root(workspace_id.as_deref())?;
            let created = workspace.create_file(
                &relative,
                content.as_deref().unwrap_or(""),
                Some(&root.workspace_id),
            )?;
            (created, root.root_path)
        };
        let abs =
            PathBuf::from(root_path).join(created.replace('/', std::path::MAIN_SEPARATOR_STR));
        let snapshot = open_document_for_state(state.inner(), &abs, true)?;
        persist_open_files(state.inner());
        return Ok(snapshot);
    }
    let snapshot = state
        .documents
        .lock()
        .unwrap()
        .new_document(workspace_id, title, content)?;
    persist_open_files(state.inner());
    Ok(snapshot)
}

#[tauri::command]
pub async fn documents_snapshot(
    state: State<'_, AppState>,
    document_id: String,
) -> AppResult<DocumentSnapshot> {
    state.documents.lock().unwrap().snapshot(&document_id)
}

/// 渲染端推送最新文本并校验 baseRevision。
#[tauri::command]
pub async fn documents_update(
    state: State<'_, AppState>,
    document_id: String,
    text: String,
    base_revision: u64,
) -> AppResult<DocumentSnapshot> {
    if text.len() > 8 * 1024 * 1024 {
        return Err(AppError::invalid_input("文本内容不合法。"));
    }
    let sessions_dir = state.paths.sessions_dir.clone();
    state
        .documents
        .lock()
        .unwrap()
        .update(&document_id, &text, base_revision, &sessions_dir)
}

/// 保存当前文稿；未绑定路径时先弹出另存为对话框。
#[tauri::command]
pub async fn documents_save(
    app: AppHandle,
    state: State<'_, AppState>,
    document_id: String,
    expected_revision: u64,
) -> AppResult<Value> {
    let _ = expected_revision;
    let has_path = state.documents.lock().unwrap().has_path(&document_id)?;
    if !has_path {
        let title = state
            .documents
            .lock()
            .unwrap()
            .default_save_name(&document_id)?;
        let Some(target) = prompt_save_target(&app, &title).await else {
            let snapshot = state.documents.lock().unwrap().snapshot(&document_id)?;
            return Ok(failed_result(snapshot, "尚未选择保存位置。"));
        };
        let owner = state.workspace.lock().unwrap().owner_for(&target);
        state
            .documents
            .lock()
            .unwrap()
            .bind_save_path(&document_id, &target, owner)?;
    }
    let sessions_dir = state.paths.sessions_dir.clone();
    let outcome = state
        .documents
        .lock()
        .unwrap()
        .save(&document_id, false, &sessions_dir)?;
    finish_save(state.inner(), outcome)
}

fn finish_save(state: &AppState, outcome: SaveOutcome) -> AppResult<Value> {
    if let Some(conflict) = &outcome.conflict {
        emit(
            &state.app,
            EVENT_DOCUMENT_CONFLICT,
            json!({ "conflict": conflict }),
        );
    }
    if outcome.result.status == "saved" {
        emit_document_changed(&state.app, outcome.result.snapshot.clone(), "save");
        persist_open_files(state);
    }
    to_value(outcome.result)
}

/// 另存为：始终弹出保存路径选择器。
#[tauri::command]
pub async fn documents_save_as(
    app: AppHandle,
    state: State<'_, AppState>,
    document_id: String,
) -> AppResult<Value> {
    let title = state
        .documents
        .lock()
        .unwrap()
        .default_save_name(&document_id)?;
    let Some(target) = prompt_save_target(&app, &title).await else {
        return Ok(Value::Null);
    };
    let owner = state.workspace.lock().unwrap().owner_for(&target);
    let sessions_dir = state.paths.sessions_dir.clone();
    let outcome = state.documents.lock().unwrap().save_as_to_path(
        &document_id,
        &target,
        owner,
        &sessions_dir,
    )?;
    finish_save(state.inner(), outcome)
}

#[tauri::command]
pub async fn documents_close(state: State<'_, AppState>, document_id: String) -> AppResult<()> {
    let sessions_dir = state.paths.sessions_dir.clone();
    state
        .documents
        .lock()
        .unwrap()
        .close(&document_id, &sessions_dir)?;
    persist_open_files(state.inner());
    Ok(())
}

#[tauri::command]
pub async fn documents_list_open(state: State<'_, AppState>) -> AppResult<Vec<DocumentSnapshot>> {
    Ok(state.documents.lock().unwrap().list_open())
}

#[tauri::command]
pub async fn documents_reorder_open(state: State<'_, AppState>, ids: Vec<String>) -> AppResult<()> {
    state.documents.lock().unwrap().reorder_open(&ids);
    persist_open_files(state.inner());
    Ok(())
}

#[tauri::command]
pub async fn documents_recent(state: State<'_, AppState>) -> AppResult<Value> {
    Ok(Value::Array(state.settings.lock().unwrap().recent_files()))
}

/// 处理磁盘冲突：reload / overwrite / saveAs。
#[tauri::command]
pub async fn documents_resolve_conflict(
    app: AppHandle,
    state: State<'_, AppState>,
    document_id: String,
    choice: String,
) -> AppResult<Value> {
    match choice.as_str() {
        "reload" => {
            let sessions_dir = state.paths.sessions_dir.clone();
            let snapshot = state
                .documents
                .lock()
                .unwrap()
                .resolve_conflict_reload(&document_id, &sessions_dir)?;
            emit_document_changed(&state.app, snapshot.clone(), "external");
            to_value(snapshot)
        }
        "overwrite" => {
            let sessions_dir = state.paths.sessions_dir.clone();
            let outcome =
                state
                    .documents
                    .lock()
                    .unwrap()
                    .save(&document_id, true, &sessions_dir)?;
            finish_save(state.inner(), outcome)
        }
        "saveAs" => {
            let title = state
                .documents
                .lock()
                .unwrap()
                .default_save_name(&document_id)?;
            let Some(target) = prompt_save_target(&app, &title).await else {
                return Ok(Value::Null);
            };
            let owner = state.workspace.lock().unwrap().owner_for(&target);
            let sessions_dir = state.paths.sessions_dir.clone();
            let outcome = state.documents.lock().unwrap().save_as_to_path(
                &document_id,
                &target,
                owner,
                &sessions_dir,
            )?;
            finish_save(state.inner(), outcome)
        }
        _ => Err(AppError::invalid_input("未知的冲突处理方式。")),
    }
}

#[tauri::command]
pub async fn documents_recovery_list(state: State<'_, AppState>) -> AppResult<Value> {
    to_value(
        state
            .documents
            .lock()
            .unwrap()
            .recovery_list(&state.paths.sessions_dir),
    )
}

#[tauri::command]
pub async fn documents_recovery_restore(
    state: State<'_, AppState>,
    document_id: String,
) -> AppResult<DocumentSnapshot> {
    let sessions_dir = state.paths.sessions_dir.clone();
    let snapshot = state
        .documents
        .lock()
        .unwrap()
        .recovery_restore(&document_id, &sessions_dir)?;
    persist_open_files(state.inner());
    Ok(snapshot)
}

#[tauri::command]
pub async fn documents_recovery_discard(
    state: State<'_, AppState>,
    document_id: String,
) -> AppResult<()> {
    let sessions_dir = state.paths.sessions_dir.clone();
    state
        .documents
        .lock()
        .unwrap()
        .recovery_discard(&document_id, &sessions_dir)
}

#[tauri::command]
pub async fn documents_inline_images(
    state: State<'_, AppState>,
    document_id: String,
    urls: Vec<String>,
) -> AppResult<Value> {
    let documents = state.documents.lock().unwrap();
    let map = crate::documents::inline_images(&document_id, &urls, &documents)?;
    to_value(map)
}

#[tauri::command]
pub async fn documents_pick_image(
    app: AppHandle,
    state: State<'_, AppState>,
    document_id: String,
) -> AppResult<Value> {
    let Some(path) = pick_file(
        &app,
        "插入图片",
        vec![(
            "图片".to_string(),
            vec![
                "png".to_string(),
                "jpg".to_string(),
                "jpeg".to_string(),
                "webp".to_string(),
                "gif".to_string(),
            ],
        )],
    )
    .await
    else {
        return Ok(Value::Null);
    };
    let metadata = std::fs::metadata(&path).map_err(|_| AppError::not_found("图片文件不存在。"))?;
    if metadata.len() > 12 * 1024 * 1024 {
        return Err(AppError::invalid_input("图片超过 12MB 限制。"));
    }
    let bytes = std::fs::read(&path)?;
    let name = path
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| "image.png".to_string());
    let folder = assets_folder(state.inner());
    let inserted =
        state
            .documents
            .lock()
            .unwrap()
            .save_image(Some(&document_id), &name, &bytes, &folder)?;
    to_value(inserted)
}

#[tauri::command]
pub async fn documents_pick_image_data(app: AppHandle) -> AppResult<Value> {
    let Some(path) = pick_file(
        &app,
        "插入图片",
        vec![(
            "图片".to_string(),
            vec![
                "png".to_string(),
                "jpg".to_string(),
                "jpeg".to_string(),
                "webp".to_string(),
                "gif".to_string(),
            ],
        )],
    )
    .await
    else {
        return Ok(Value::Null);
    };
    let picked = pick_image_data(&path)?;
    to_value(picked)
}

#[tauri::command]
pub async fn documents_save_image(
    state: State<'_, AppState>,
    document_id: Option<String>,
    name: String,
    mime: String,
    bytes: Vec<u8>,
) -> AppResult<Value> {
    let _ = mime;
    if bytes.len() > 12 * 1024 * 1024 {
        return Err(AppError::invalid_input("图片超过 12MB 限制。"));
    }
    let folder = assets_folder(state.inner());
    let inserted = state.documents.lock().unwrap().save_image(
        document_id.as_deref(),
        &name,
        &bytes,
        &folder,
    )?;
    to_value(inserted)
}
