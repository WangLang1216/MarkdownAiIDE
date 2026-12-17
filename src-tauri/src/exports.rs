//! 导出服务：HTML/Markdown 直接落盘，Markdown 压缩包/单文件内联，
//! PDF 通过系统 Edge/Chromium 无头打印生成，其他格式经 Pandoc 子进程转换。

use crate::documents::{inline_images, DocumentService};
use crate::error::{AppError, AppResult};
use crate::paths::AppPaths;
use crate::utils::{atomic_write_file, new_id, to_posix};
use base64::Engine;
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_HTML_BYTES: usize = 60 * 1024 * 1024;
const MAX_INLINE_IMAGE_BYTES: usize = 40 * 1024 * 1024;

/// 导出结果（与前端 `{ ok, path, message }` 对齐）。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    pub ok: bool,
    pub path: Option<String>,
    pub message: String,
}

pub fn save_text_file(target: &Path, content: &str, _label: &str) -> AppResult<ExportResult> {
    if content.len() > MAX_HTML_BYTES {
        return Err(AppError::new("EXPORT_FAILED", "导出内容超过 60MB 限制。"));
    }
    atomic_write_file(target, content.as_bytes())?;
    let name = target
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_default();
    Ok(ExportResult {
        ok: true,
        path: Some(target.to_string_lossy().to_string()),
        message: format!("已导出 {name}"),
    })
}

/// 从 Markdown 中收集本地图片引用（跳过 http/data 链接）。
pub fn collect_image_refs(text: &str) -> Vec<String> {
    // 支持 `![alt](path)`、`![alt](<path with spaces>)` 以及可选的标题。
    let pattern =
        Regex::new(r#"!\[[^\]]*\]\((?:<([^>]+)>|([^)\s]+))(?:\s+(?:"[^"]*"|'[^']*'))?\s*\)"#)
            .unwrap();
    let mut refs = Vec::new();
    for captures in pattern.captures_iter(text) {
        let Some(value) = captures
            .get(1)
            .or_else(|| captures.get(2))
            .map(|item| item.as_str())
        else {
            continue;
        };
        let cleaned = value.trim();
        if cleaned.is_empty()
            || cleaned.starts_with("http://")
            || cleaned.starts_with("https://")
            || cleaned.starts_with("data:")
            || cleaned.starts_with("mdres:")
            || cleaned.starts_with('#')
        {
            continue;
        }
        if !refs.iter().any(|item| item == cleaned) {
            refs.push(cleaned.to_string());
        }
    }
    refs
}

/// 导出 Markdown 压缩包：Markdown 本体 + 同目录相对路径资源。
pub fn save_markdown_bundle(
    document_id: &str,
    text: &str,
    suggested_name: &str,
    target: &Path,
    documents: &DocumentService,
    _paths: &AppPaths,
) -> AppResult<ExportResult> {
    let abs_path = documents
        .get_abs_path(document_id)
        .ok_or_else(|| AppError::invalid_input("请先保存文稿，再导出压缩包。"))?;
    let base_dir = abs_path
        .parent()
        .ok_or_else(|| AppError::invalid_input("文稿路径无效。"))?;
    let base_name = Path::new(suggested_name)
        .file_stem()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| "未命名".to_string());
    if text.len() > MAX_HTML_BYTES {
        return Err(AppError::new("EXPORT_FAILED", "导出内容超过 60MB 限制。"));
    }
    let file = fs::File::create(target)?;
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    writer
        .start_file(format!("{base_name}.md"), options)
        .map_err(|error| {
            AppError::new("EXPORT_FAILED", "创建压缩包失败。").with_details(error.to_string())
        })?;
    writer.write_all(text.as_bytes()).map_err(|error| {
        AppError::new("EXPORT_FAILED", "写入压缩包失败。").with_details(error.to_string())
    })?;
    let mut missing = 0usize;
    for reference in collect_image_refs(text) {
        let decoded = percent_decode(&reference);
        let relative = decoded.split(['?', '#']).next().unwrap_or(&decoded);
        let candidate = base_dir.join(relative);
        if !candidate.starts_with(base_dir) {
            missing += 1;
            continue;
        }
        let Ok(bytes) = fs::read(&candidate) else {
            missing += 1;
            continue;
        };
        let entry_name = to_posix(Path::new(relative));
        writer.start_file(entry_name, options).map_err(|error| {
            AppError::new("EXPORT_FAILED", "写入压缩包失败。").with_details(error.to_string())
        })?;
        let _ = writer.write_all(&bytes);
    }
    writer.finish().map_err(|error| {
        AppError::new("EXPORT_FAILED", "完成压缩包失败。").with_details(error.to_string())
    })?;
    let name = target
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_default();
    let note = if missing > 0 {
        format!("（{missing} 张图片缺失，已跳过）")
    } else {
        String::new()
    };
    Ok(ExportResult {
        ok: true,
        path: Some(target.to_string_lossy().to_string()),
        message: format!("已导出 {name}{note}"),
    })
}

/// 导出单文件 Markdown：本地图片内联为 base64。
pub fn save_markdown_inline(
    document_id: &str,
    text: &str,
    target: &Path,
    documents: &DocumentService,
) -> AppResult<ExportResult> {
    let refs = collect_image_refs(text);
    let mut output = text.to_string();
    let mut missing = 0usize;
    let mut total = 0usize;
    for reference in refs {
        let map = inline_images(document_id, std::slice::from_ref(&reference), documents)?;
        let Some(data_url) = map.get(&reference) else {
            missing += 1;
            continue;
        };
        let bytes_len = data_url.len();
        if total + bytes_len > MAX_INLINE_IMAGE_BYTES {
            missing += 1;
            continue;
        }
        total += bytes_len;
        output = output.replace(&format!("]({reference})"), &format!("]({data_url})"));
    }
    if output.len() > MAX_HTML_BYTES {
        return Err(AppError::new(
            "EXPORT_FAILED",
            "内联后的文件超过 60MB，请改用压缩包导出。",
        ));
    }
    atomic_write_file(target, output.as_bytes())?;
    let name = target
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_default();
    let note = if missing > 0 {
        format!("（{missing} 张图片缺失，已跳过）")
    } else {
        String::new()
    };
    Ok(ExportResult {
        ok: true,
        path: Some(target.to_string_lossy().to_string()),
        message: format!("已导出 {name}{note}"),
    })
}

/// 通过 Edge/Chromium 无头模式把 HTML 打印成 PDF。
pub struct PdfInput {
    pub html: String,
    pub page_size: String,
    pub margin_mm: f64,
    pub landscape: bool,
}

pub fn save_pdf(input: &PdfInput, target: &Path, cache_dir: &Path) -> AppResult<ExportResult> {
    if input.html.len() > MAX_HTML_BYTES {
        return Err(AppError::new("EXPORT_FAILED", "导出内容超过 60MB 限制。"));
    }
    let temp_dir = cache_dir.join("exports");
    fs::create_dir_all(&temp_dir)?;
    let temp_html = temp_dir.join(format!("{}.html", new_id("print")));
    let html = inject_print_css(&input.html, input);
    fs::write(&temp_html, html)?;
    let browser = find_headless_browser().ok_or_else(|| {
        AppError::new(
            "EXPORT_FAILED",
            "未找到可用于导出 PDF 的 Edge/Chromium 浏览器。",
        )
    })?;
    let file_url = format!("file:///{}", to_posix(&temp_html).trim_start_matches('/'));
    let output = Command::new(browser)
        .arg("--headless=new")
        .arg("--disable-gpu")
        .arg("--no-pdf-header-footer")
        .arg("--no-first-run")
        .arg("--disable-extensions")
        .arg(format!("--print-to-pdf={}", target.to_string_lossy()))
        .arg(file_url)
        .output();
    let _ = fs::remove_file(&temp_html);
    match output {
        Ok(_result)
            if target.exists()
                && target
                    .metadata()
                    .map(|meta| meta.len() > 0)
                    .unwrap_or(false) =>
        {
            let name = target
                .file_name()
                .map(|value| value.to_string_lossy().to_string())
                .unwrap_or_default();
            Ok(ExportResult {
                ok: true,
                path: Some(target.to_string_lossy().to_string()),
                message: format!("已导出 {name}"),
            })
        }
        Ok(result) => Err(AppError::new(
            "EXPORT_FAILED",
            "PDF 生成失败，请检查内容中的图片或字体。",
        )
        .with_details(
            String::from_utf8_lossy(&result.stderr)
                .chars()
                .take(400)
                .collect::<String>(),
        )),
        Err(error) => Err(
            AppError::new("EXPORT_FAILED", "无法启动无头浏览器生成 PDF。")
                .with_details(error.to_string()),
        ),
    }
}

fn inject_print_css(html: &str, input: &PdfInput) -> String {
    let size = if input.page_size == "Letter" {
        "Letter"
    } else {
        "A4"
    };
    let orientation = if input.landscape { " landscape" } else { "" };
    let margin = input.margin_mm.clamp(5.0, 40.0);
    let style = format!(
        "<style>@page {{ size: {size}{orientation}; margin: {margin}mm !important; }} @media print {{ body {{ -webkit-print-color-adjust: exact; print-color-adjust: exact; }} }}</style>"
    );
    if let Some(index) = html.to_lowercase().find("</head>") {
        let mut output = String::with_capacity(html.len() + style.len());
        output.push_str(&html[..index]);
        output.push_str(&style);
        output.push_str(&html[index..]);
        output
    } else {
        format!("{style}{html}")
    }
}

fn find_headless_browser() -> Option<PathBuf> {
    let candidates = [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        "/usr/bin/microsoft-edge",
        "/usr/bin/google-chrome",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    ];
    candidates
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.exists())
}

/// 探测 Pandoc 可用性。
pub fn pandoc_status() -> Value {
    match Command::new("pandoc").arg("--version").output() {
        Ok(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let version = stdout.lines().next().unwrap_or("pandoc").trim().to_string();
            json!({
                "available": true,
                "version": version,
                "path": "pandoc",
                "message": format!("已检测到 {version}")
            })
        }
        _ => json!({
            "available": false,
            "version": null,
            "path": null,
            "message": "未找到 Pandoc，请先安装并加入 PATH。"
        }),
    }
}

/// Pandoc 导入转换：读取外部格式并生成 Markdown。
pub fn pandoc_import(source: &Path, format: &str, cache_dir: &Path) -> AppResult<Value> {
    if !pandoc_status()
        .get("available")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(AppError::new(
            "PANDOC_MISSING",
            "未找到 Pandoc，无法使用该格式转换。",
        ));
    }
    let output_path = cache_dir.join(format!("{}.md", new_id("import")));
    let result = Command::new("pandoc")
        .arg(source)
        .arg("-f")
        .arg(format)
        .arg("-t")
        .arg("gfm")
        .arg("-o")
        .arg(&output_path)
        .output()
        .map_err(|error| {
            AppError::new("EXPORT_FAILED", "无法启动 Pandoc。").with_details(error.to_string())
        })?;
    if !result.status.success() {
        return Ok(json!({
            "ok": false,
            "outputPath": null,
            "warnings": [],
            "message": String::from_utf8_lossy(&result.stderr).chars().take(400).collect::<String>()
        }));
    }
    let markdown = fs::read_to_string(&output_path).unwrap_or_default();
    Ok(json!({
        "ok": true,
        "outputPath": output_path.to_string_lossy(),
        "markdown": markdown,
        "warnings": [],
        "message": format!("已导入 {}", source.file_name().map(|value| value.to_string_lossy().to_string()).unwrap_or_default())
    }))
}

/// Pandoc 导出转换：把 Markdown 正文写为临时文件后转换到目标格式。
pub fn pandoc_export(
    markdown: &str,
    format: &str,
    target: &Path,
    reference_doc: Option<&Path>,
    cache_dir: &Path,
) -> AppResult<Value> {
    if !pandoc_status()
        .get("available")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(AppError::new(
            "PANDOC_MISSING",
            "未找到 Pandoc，无法使用该格式转换。",
        ));
    }
    let temp_dir = cache_dir.join("exports");
    fs::create_dir_all(&temp_dir)?;
    let input_path = temp_dir.join(format!("{}.md", new_id("export")));
    fs::write(&input_path, markdown)?;
    let mut command = Command::new("pandoc");
    command
        .arg(&input_path)
        .arg("-f")
        .arg("gfm+tex_math_dollars+footnotes")
        .arg("-o")
        .arg(target);
    if let Some(reference) = reference_doc {
        command.arg(format!("--reference-doc={}", reference.to_string_lossy()));
    }
    let output = command.output().map_err(|error| {
        AppError::new("EXPORT_FAILED", "无法启动 Pandoc。").with_details(error.to_string())
    })?;
    let _ = fs::remove_file(&input_path);
    if !output.status.success() {
        return Ok(json!({
            "ok": false,
            "outputPath": null,
            "warnings": [],
            "message": String::from_utf8_lossy(&output.stderr).chars().take(400).collect::<String>()
        }));
    }
    let _ = format;
    Ok(json!({
        "ok": true,
        "outputPath": target.to_string_lossy(),
        "warnings": [],
        "message": format!("已导出 {}", target.file_name().map(|value| value.to_string_lossy().to_string()).unwrap_or_default())
    }))
}

fn percent_decode(input: &str) -> String {
    let mut bytes = Vec::with_capacity(input.len());
    let raw = input.as_bytes();
    let mut index = 0;
    while index < raw.len() {
        if raw[index] == b'%' && index + 2 < raw.len() {
            if let Ok(value) = u8::from_str_radix(&input[index + 1..index + 3], 16) {
                bytes.push(value);
                index += 3;
                continue;
            }
        }
        bytes.push(raw[index]);
        index += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// 保留给后续导出路径扩展的辅助函数。
pub fn default_extension(format: &str) -> &'static str {
    match format {
        "docx" => "docx",
        "odt" => "odt",
        "epub" => "epub",
        "html" => "html",
        "latex" => "tex",
        _ => "bin",
    }
}

/// 测试用的简单 base64 内联（避免重复引入）。
#[allow(dead_code)]
fn encode_base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_local_image_refs_only() {
        let text = "![a](assets/a.png)\n![b](https://example.com/x.png)\n![c](<assets/c d.webp>)";
        let refs = collect_image_refs(text);
        assert_eq!(
            refs,
            vec!["assets/a.png".to_string(), "assets/c d.webp".to_string()]
        );
    }
}
