//! 导出相关 Tauri commands：HTML/Markdown 落盘、PDF 打印与 Pandoc 转换。

use crate::commands::save_file;
use crate::error::{AppError, AppResult};
use crate::exports::{self, ExportResult, PdfInput};
use crate::state::AppState;
use serde_json::{json, Value};
use std::path::Path;
use tauri::{AppHandle, State};

fn cancelled_export() -> ExportResult {
    ExportResult {
        ok: false,
        path: None,
        message: "已取消导出。".to_string(),
    }
}

#[tauri::command]
pub async fn exports_save_html(
    app: AppHandle,
    html: String,
    suggested_name: String,
) -> AppResult<Value> {
    let Some(target) = save_file(
        &app,
        "导出 HTML",
        &suggested_name,
        vec![("HTML 网页".to_string(), vec!["html".to_string()])],
    )
    .await
    else {
        return Ok(serde_json::to_value(cancelled_export()).unwrap());
    };
    let result = exports::save_text_file(&target, &html, "HTML 网页")?;
    Ok(serde_json::to_value(result).unwrap())
}

#[tauri::command]
pub async fn exports_save_markdown(
    app: AppHandle,
    text: String,
    suggested_name: String,
) -> AppResult<Value> {
    let Some(target) = save_file(
        &app,
        "导出 Markdown",
        &suggested_name,
        vec![("Markdown 文档".to_string(), vec!["md".to_string()])],
    )
    .await
    else {
        return Ok(serde_json::to_value(cancelled_export()).unwrap());
    };
    let result = exports::save_text_file(&target, &text, "Markdown 文档")?;
    Ok(serde_json::to_value(result).unwrap())
}

#[tauri::command]
pub async fn exports_save_markdown_bundle(
    app: AppHandle,
    state: State<'_, AppState>,
    document_id: String,
    text: String,
    suggested_name: String,
) -> AppResult<Value> {
    let base = Path::new(&suggested_name)
        .file_stem()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| "未命名".to_string());
    let Some(target) = save_file(
        &app,
        "导出 Markdown 压缩包",
        &format!("{base}.zip"),
        vec![("Markdown 压缩包".to_string(), vec!["zip".to_string()])],
    )
    .await
    else {
        return Ok(serde_json::to_value(cancelled_export()).unwrap());
    };
    let documents = state.documents.lock().unwrap();
    let result = exports::save_markdown_bundle(
        &document_id,
        &text,
        &suggested_name,
        &target,
        &documents,
        &state.paths,
    )?;
    Ok(serde_json::to_value(result).unwrap())
}

#[tauri::command]
pub async fn exports_save_markdown_inline(
    app: AppHandle,
    state: State<'_, AppState>,
    document_id: String,
    text: String,
    suggested_name: String,
) -> AppResult<Value> {
    let base = Path::new(&suggested_name)
        .file_stem()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| "未命名".to_string());
    let Some(target) = save_file(
        &app,
        "导出 Markdown 单文件",
        &format!("{base}.md"),
        vec![("Markdown 文档".to_string(), vec!["md".to_string()])],
    )
    .await
    else {
        return Ok(serde_json::to_value(cancelled_export()).unwrap());
    };
    let documents = state.documents.lock().unwrap();
    let result = exports::save_markdown_inline(&document_id, &text, &target, &documents)?;
    Ok(serde_json::to_value(result).unwrap())
}

#[tauri::command]
pub async fn exports_save_pdf(
    app: AppHandle,
    state: State<'_, AppState>,
    input: Value,
) -> AppResult<Value> {
    let html = input
        .get("html")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::invalid_input("HTML 内容不合法。"))?
        .to_string();
    let suggested = input
        .get("suggestedName")
        .and_then(Value::as_str)
        .unwrap_or("导出.pdf")
        .to_string();
    let page_size = input
        .get("pageSize")
        .and_then(Value::as_str)
        .unwrap_or("A4")
        .to_string();
    let margin_mm = input
        .get("marginMm")
        .and_then(Value::as_f64)
        .unwrap_or(18.0);
    let landscape = input
        .get("landscape")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let Some(target) = save_file(
        &app,
        "导出 PDF",
        &suggested,
        vec![("PDF 文档".to_string(), vec!["pdf".to_string()])],
    )
    .await
    else {
        return Ok(json!({ "ok": false, "path": null, "message": "已取消导出。" }));
    };
    let cache_dir = state.paths.cache_dir.clone();
    let target_clone = target.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let pdf = PdfInput {
            html,
            page_size,
            margin_mm,
            landscape,
        };
        exports::save_pdf(&pdf, &target_clone, &cache_dir)
    })
    .await
    .map_err(|error| {
        AppError::new("EXPORT_FAILED", "PDF 导出任务失败。").with_details(error.to_string())
    })??;
    Ok(serde_json::to_value(result).unwrap())
}

#[tauri::command]
pub async fn exports_pandoc_status() -> AppResult<Value> {
    Ok(exports::pandoc_status())
}

/// Pandoc 导入/导出：导入可选择外部文件，导出把 Markdown 转为目标格式。
#[tauri::command]
pub async fn exports_pandoc_convert(
    app: AppHandle,
    state: State<'_, AppState>,
    input: Value,
) -> AppResult<Value> {
    let direction = input
        .get("direction")
        .and_then(Value::as_str)
        .unwrap_or("export");
    let format = input
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or("docx")
        .to_string();
    let cache_dir = state.paths.cache_dir.clone();
    if direction == "import" {
        let extension = if format == "latex" { "tex" } else { &format };
        let Some(source) = super::pick_file(
            &app,
            "选择要导入的文件",
            vec![("文档".to_string(), vec![extension.to_string()])],
        )
        .await
        else {
            return Ok(json!({
                "ok": false,
                "outputPath": null,
                "warnings": [],
                "message": "已取消导入。"
            }));
        };
        let pandoc_format = if format == "latex" {
            "latex".to_string()
        } else {
            format.clone()
        };
        let result = tauri::async_runtime::spawn_blocking(move || {
            exports::pandoc_import(&source, &pandoc_format, &cache_dir)
        })
        .await
        .map_err(|error| {
            AppError::new("EXPORT_FAILED", "Pandoc 任务失败。").with_details(error.to_string())
        })??;
        return Ok(result);
    }
    let markdown = input.get("markdown").and_then(Value::as_str).unwrap_or("");
    let extension = exports::default_extension(&format);
    let suggested = input
        .get("suggestedName")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("导出.{extension}"));
    let reference_doc = input
        .get("referenceDocPath")
        .and_then(Value::as_str)
        .map(std::path::PathBuf::from);
    let Some(target) = save_file(
        &app,
        "Pandoc 导出",
        &suggested,
        vec![(format.clone(), vec![extension.to_string()])],
    )
    .await
    else {
        return Ok(json!({
            "ok": false,
            "outputPath": null,
            "warnings": [],
            "message": "已取消导出。"
        }));
    };
    let markdown = markdown.to_string();
    let format_clone = format.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        exports::pandoc_export(
            &markdown,
            &format_clone,
            &target,
            reference_doc.as_deref(),
            &cache_dir,
        )
    })
    .await
    .map_err(|error| {
        AppError::new("EXPORT_FAILED", "Pandoc 任务失败。").with_details(error.to_string())
    })??;
    Ok(result)
}
