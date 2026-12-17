//! AI 相关 commands：Agent、附件、参考材料、续写与变更提案入口。

use crate::commands::{pick_files, to_value};
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use serde_json::{json, Value};
use tauri::State;

/* -------------------------------- Agent ------------------------------- */

#[tauri::command]
pub async fn agent_start(state: State<'_, AppState>, input: Value) -> AppResult<Value> {
    let provider_id = input
        .get("providerId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let provider = {
        let providers = state.providers.lock().unwrap();
        match provider_id {
            Some(id) => providers.get(&id)?,
            None => providers.get_default()?,
        }
    };
    let document_id = input
        .get("documentId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let (document_title, context) = match document_id.as_deref() {
        Some(id) => {
            let documents = state.documents.lock().unwrap();
            match documents.snapshot(id) {
                Ok(snapshot) => (Some(snapshot.title), Some(snapshot.text)),
                Err(_) => (None, None),
            }
        }
        None => (None, None),
    };
    let mut enriched = input;
    if let Some(title) = document_title {
        enriched["documentTitle"] = json!(title);
    }
    let task_id = state.agent.start(
        state.app.clone(),
        &enriched,
        provider,
        state.secrets.clone(),
        context,
    )?;
    Ok(json!({ "taskId": task_id }))
}

#[tauri::command]
pub async fn agent_cancel(state: State<'_, AppState>, task_id: String) -> AppResult<()> {
    state.agent.cancel(&task_id);
    Ok(())
}

#[tauri::command]
pub async fn agent_answer(_state: State<'_, AppState>, _answer: Value) -> AppResult<()> {
    Ok(())
}

#[tauri::command]
pub async fn agent_snapshot(state: State<'_, AppState>, task_id: String) -> AppResult<Value> {
    Ok(state.agent.snapshot(&task_id).unwrap_or(Value::Null))
}

#[tauri::command]
pub async fn agent_history(
    state: State<'_, AppState>,
    document_id: Option<String>,
    offset: usize,
) -> AppResult<Value> {
    Ok(Value::Array(
        state.agent.history(document_id.as_deref(), offset),
    ))
}

#[tauri::command]
pub async fn agent_delete_history(
    state: State<'_, AppState>,
    document_id: Option<String>,
    ids: Option<Vec<String>>,
) -> AppResult<()> {
    state
        .agent
        .delete_history(document_id.as_deref(), ids.as_deref());
    Ok(())
}

/* ------------------------------- Changes ------------------------------ */

#[tauri::command]
pub async fn changes_review(
    _state: State<'_, AppState>,
    change_set_id: String,
) -> AppResult<Value> {
    let _ = change_set_id;
    Err(AppError::not_found(
        "Tauri 分支尚未接入变更提案审阅，当前 Agent 以文本回复模式运行。",
    ))
}

#[tauri::command]
pub async fn changes_accept(
    _state: State<'_, AppState>,
    change_set_id: String,
    proposal_digest: String,
    document_id: Option<String>,
) -> AppResult<Value> {
    let _ = (change_set_id, proposal_digest, document_id);
    Err(AppError::new(
        "CAPABILITY_MISSING",
        "Tauri 分支尚未接入多文件变更事务。",
    ))
}

#[tauri::command]
pub async fn changes_reject(
    _state: State<'_, AppState>,
    change_set_id: String,
    document_id: Option<String>,
) -> AppResult<()> {
    let _ = (change_set_id, document_id);
    Ok(())
}

#[tauri::command]
pub async fn changes_restore(
    _state: State<'_, AppState>,
    transaction_id: String,
) -> AppResult<Value> {
    let _ = transaction_id;
    Err(AppError::new(
        "CAPABILITY_MISSING",
        "Tauri 分支尚未接入事务恢复。",
    ))
}

#[tauri::command]
pub async fn changes_list(_state: State<'_, AppState>) -> AppResult<Value> {
    Ok(json!([]))
}

/* ------------------------------ Attachments --------------------------- */

#[tauri::command]
pub async fn attachments_add_from_dialog(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> AppResult<Value> {
    let Some(files) = pick_files(
        &app,
        "选择图片作为参考",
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
        return Ok(json!([]));
    };
    let mut added = Vec::new();
    let mut attachments = state.attachments.lock().unwrap();
    for path in files.into_iter().take(6) {
        let name = path
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| "图片".to_string());
        if let Ok(bytes) = std::fs::read(&path) {
            if let Ok(attachment) = attachments.add_from_bytes(&name, &bytes) {
                added.push(attachment);
            }
        }
    }
    to_value(added)
}

#[tauri::command]
pub async fn attachments_add_from_bytes(
    state: State<'_, AppState>,
    name: String,
    mime: String,
    bytes: Vec<u8>,
) -> AppResult<Value> {
    let _ = mime;
    let attachment = state
        .attachments
        .lock()
        .unwrap()
        .add_from_bytes(&name, &bytes)?;
    to_value(attachment)
}

#[tauri::command]
pub async fn attachments_list(state: State<'_, AppState>) -> AppResult<Value> {
    to_value(state.attachments.lock().unwrap().list())
}

#[tauri::command]
pub async fn attachments_remove(
    state: State<'_, AppState>,
    attachment_id: String,
) -> AppResult<()> {
    state.attachments.lock().unwrap().remove(&attachment_id)
}

#[tauri::command]
pub async fn attachments_data_url(
    state: State<'_, AppState>,
    attachment_id: String,
) -> AppResult<Option<String>> {
    Ok(state.attachments.lock().unwrap().data_url(&attachment_id))
}

/* ------------------------------ References ---------------------------- */

#[tauri::command]
pub async fn references_add(state: State<'_, AppState>, input: Value) -> AppResult<Value> {
    let kind = input.get("kind").and_then(Value::as_str).unwrap_or("file");
    let roles = input
        .get("roles")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|list| !list.is_empty())
        .unwrap_or_else(|| vec!["facts".to_string()]);
    match kind {
        "document" => {
            let document_id = input
                .get("documentId")
                .and_then(Value::as_str)
                .ok_or_else(|| AppError::invalid_input("缺少文稿标识。"))?;
            let snapshot = state.documents.lock().unwrap().snapshot(document_id)?;
            let title = input
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(&snapshot.title)
                .to_string();
            let mut references = state.references.lock().unwrap();
            references.add_text(&title, "document", &roles, &snapshot.text, json!({}))
        }
        "file" => {
            let path = input
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| AppError::invalid_input("缺少文件路径。"))?;
            let mut references = state.references.lock().unwrap();
            references.add_file(std::path::Path::new(path), &roles)
        }
        "web" => {
            let url = input.get("url").and_then(Value::as_str).unwrap_or_default();
            Err(AppError::new(
                "SOURCE_UNREADABLE",
                format!("网页正文抓取在 Tauri 分支中待接入（{url}）。"),
            ))
        }
        _ => Err(AppError::invalid_input("未知的参考材料类型。")),
    }
}

#[tauri::command]
pub async fn references_add_file_dialog(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> AppResult<Value> {
    let Some(files) = pick_files(
        &app,
        "选择参考文件",
        vec![(
            "Markdown / 文本".to_string(),
            vec![
                "md".to_string(),
                "markdown".to_string(),
                "mdx".to_string(),
                "txt".to_string(),
            ],
        )],
    )
    .await
    else {
        return Ok(json!([]));
    };
    let mut added = Vec::new();
    let mut references = state.references.lock().unwrap();
    for path in files.into_iter().take(6) {
        if let Ok(asset) = references.add_file(&path, &["facts".to_string()]) {
            added.push(asset);
        }
    }
    to_value(added)
}

#[tauri::command]
pub async fn references_add_from_bytes(
    state: State<'_, AppState>,
    name: String,
    bytes: Vec<u8>,
) -> AppResult<Value> {
    if bytes.len() > 15 * 1024 * 1024 {
        return Err(AppError::invalid_input("参考文件超过 15MB 限制。"));
    }
    let content = String::from_utf8_lossy(&bytes).into_owned();
    let title = std::path::Path::new(&name)
        .file_stem()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or(name);
    state.references.lock().unwrap().add_text(
        &title,
        "file",
        &["facts".to_string()],
        &content,
        json!({}),
    )
}

#[tauri::command]
pub async fn references_list(state: State<'_, AppState>) -> AppResult<Value> {
    Ok(state.references.lock().unwrap().list())
}

#[tauri::command]
pub async fn references_remove(state: State<'_, AppState>, source_id: String) -> AppResult<()> {
    state.references.lock().unwrap().remove(&source_id)
}

#[tauri::command]
pub async fn references_preview(
    state: State<'_, AppState>,
    source_id: String,
    offset: Option<usize>,
) -> AppResult<Value> {
    state
        .references
        .lock()
        .unwrap()
        .preview(&source_id, offset.unwrap_or(0))
}

#[tauri::command]
pub async fn references_preview_pdf(
    state: State<'_, AppState>,
    source_id: String,
) -> AppResult<Option<Vec<u8>>> {
    Ok(state.references.lock().unwrap().preview_pdf(&source_id))
}

#[tauri::command]
pub async fn references_set_roles(
    state: State<'_, AppState>,
    source_id: String,
    roles: Vec<String>,
) -> AppResult<Value> {
    state
        .references
        .lock()
        .unwrap()
        .set_roles(&source_id, roles)
}

/* ------------------------------ Prediction ---------------------------- */

/// 光标续写：当前分支返回空候选，避免在编辑器内产生意外插入。
#[tauri::command]
pub async fn prediction_request(_state: State<'_, AppState>, _input: Value) -> AppResult<Value> {
    Ok(Value::Null)
}

#[tauri::command]
pub async fn prediction_cancel(_state: State<'_, AppState>, _request_id: String) -> AppResult<()> {
    Ok(())
}
