//! AI 相关 commands：Agent、变更审阅、附件、参考材料、联网与光标续写。

use crate::commands::{pick_files, to_value};
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::web;
use serde_json::{json, Value};
use tauri::State;

/* -------------------------------- Agent ------------------------------- */

#[tauri::command]
pub async fn agent_start(state: State<'_, AppState>, input: Value) -> AppResult<Value> {
    let task_id = state.agent.start(state.app.clone(), &input)?;
    Ok(json!({ "taskId": task_id }))
}

#[tauri::command]
pub async fn agent_cancel(state: State<'_, AppState>, task_id: String) -> AppResult<()> {
    state.agent.cancel(&state.app, &task_id);
    Ok(())
}

#[tauri::command]
pub async fn agent_answer(state: State<'_, AppState>, answer: Value) -> AppResult<()> {
    state.agent.answer(&answer)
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
pub async fn changes_review(state: State<'_, AppState>, change_set_id: String) -> AppResult<Value> {
    let runtime = state.runtime();
    let review = runtime
        .changes
        .lock()
        .unwrap()
        .review(&runtime, &change_set_id)?;
    Ok(review)
}

#[tauri::command]
pub async fn changes_accept(
    state: State<'_, AppState>,
    change_set_id: String,
    proposal_digest: String,
    document_id: Option<String>,
) -> AppResult<Value> {
    let _ = document_id;
    let runtime = state.runtime();
    crate::changes::accept(&runtime, &state.app, &change_set_id, &proposal_digest).await
}

#[tauri::command]
pub async fn changes_reject(
    state: State<'_, AppState>,
    change_set_id: String,
    document_id: Option<String>,
) -> AppResult<()> {
    let _ = document_id;
    state.changes.lock().unwrap().reject(&change_set_id)
}

#[tauri::command]
pub async fn changes_restore(
    state: State<'_, AppState>,
    transaction_id: String,
) -> AppResult<Value> {
    let runtime = state.runtime();
    crate::changes::restore(&runtime, &state.app, &transaction_id).await
}

#[tauri::command]
pub async fn changes_list(state: State<'_, AppState>) -> AppResult<Value> {
    to_value(state.changes.lock().unwrap().list())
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

fn parse_roles(input: &Value) -> Vec<String> {
    input
        .get("roles")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|list| !list.is_empty())
        .unwrap_or_else(|| vec!["facts".to_string()])
}

#[tauri::command]
pub async fn references_add(state: State<'_, AppState>, input: Value) -> AppResult<Value> {
    let kind = input.get("kind").and_then(Value::as_str).unwrap_or("file");
    let roles = parse_roles(&input);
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
            let url = input
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if url.is_empty() {
                return Err(AppError::invalid_input("缺少网页链接。"));
            }
            let settings = state.settings.lock().unwrap().get();
            let page = web::fetch_for_task(&settings, url).await?;
            let mut references = state.references.lock().unwrap();
            references.add_page(&page, &roles, input.get("title").and_then(Value::as_str))
        }
        "image" => {
            let attachment_id = input
                .get("attachmentId")
                .and_then(Value::as_str)
                .ok_or_else(|| AppError::invalid_input("缺少附件标识。"))?;
            let (title, url) = {
                let attachments = state.attachments.lock().unwrap();
                let item = attachments
                    .list()
                    .into_iter()
                    .find(|item| item.attachment_id == attachment_id)
                    .ok_or_else(|| AppError::not_found("附件不存在或已清理。"))?;
                let url = attachments
                    .data_url(&attachment_id)
                    .ok_or_else(|| AppError::new("SOURCE_UNREADABLE", "附件图片数据缺失。"))?;
                (item.name, url)
            };
            let mut references = state.references.lock().unwrap();
            references.add_image(&title, &url, attachment_id)
        }
        _ => Err(AppError::invalid_input("未知的参考材料类型。")),
    }
}

/// 参考文件选择器：覆盖 Markdown、PDF、Office 与网页文件。
#[tauri::command]
pub async fn references_add_file_dialog(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> AppResult<Value> {
    let Some(files) = pick_files(
        &app,
        "选择参考文件",
        vec![(
            "文档资料".to_string(),
            vec![
                "md".to_string(),
                "markdown".to_string(),
                "mdx".to_string(),
                "txt".to_string(),
                "pdf".to_string(),
                "docx".to_string(),
                "pptx".to_string(),
                "xlsx".to_string(),
                "odt".to_string(),
                "ods".to_string(),
                "odp".to_string(),
                "htm".to_string(),
                "html".to_string(),
                "csv".to_string(),
                "json".to_string(),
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
        match references.add_file(&path, &["facts".to_string()]) {
            Ok(asset) => added.push(asset),
            Err(error) => return Err(error),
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
    let extension = std::path::Path::new(&name)
        .extension()
        .map(|value| value.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let title = std::path::Path::new(&name)
        .file_stem()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| name.clone());
    let roles = vec!["facts".to_string()];
    let mut references = state.references.lock().unwrap();
    if matches!(
        extension.as_str(),
        "md" | "markdown" | "mdx" | "txt" | "csv" | "json"
    ) {
        let content = String::from_utf8_lossy(&bytes).into_owned();
        return references.add_text(
            &title,
            "file",
            &roles,
            &content,
            json!({ "relativePath": name }),
        );
    }
    // 二进制格式（PDF/Office/网页等）写入临时文件后复用 add_file 解析链路
    let temp_dir = std::env::temp_dir();
    let temp_path = temp_dir.join(format!(
        "{}{}",
        crate::utils::new_id("ref"),
        if extension.is_empty() {
            ".bin".to_string()
        } else {
            format!(".{extension}")
        }
    ));
    std::fs::write(&temp_path, &bytes).map_err(|error| {
        AppError::new("SOURCE_UNREADABLE", "写入参考临时文件失败。").with_details(error.to_string())
    })?;
    let result = references.add_file(&temp_path, &roles);
    let _ = std::fs::remove_file(&temp_path);
    let asset = result?;
    Ok(asset)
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

#[tauri::command]
pub async fn prediction_request(state: State<'_, AppState>, input: Value) -> AppResult<Value> {
    let runtime = state.runtime();
    let predictions = std::sync::Arc::clone(&state.predictions);
    crate::prediction::request(&runtime, &predictions, &input).await
}

#[tauri::command]
pub async fn prediction_cancel(state: State<'_, AppState>, request_id: String) -> AppResult<()> {
    state.predictions.lock().unwrap().cancel(&request_id);
    Ok(())
}
