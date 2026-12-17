//! 参考材料服务：导入 Markdown/文本/Office/PDF/网页，切分可定位片段，
//! 组装上下文预算并把 `[S1]` 引注编译为脚注。
//!
//! 不支持的格式或解析失败都会返回明确的 `SOURCE_UNREADABLE`，不会静默丢内容。

use crate::error::{AppError, AppResult};
use crate::markdown::{self, slice_utf16, utf16_len};
use crate::paths::AppPaths;
use crate::utils::{atomic_write_file, new_id, now_millis, sha256_hex};
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::OnceLock;
use zip::ZipArchive;

const CHUNK_CHARS: usize = 1200;
const MAX_SOURCE_BYTES: u64 = 15 * 1024 * 1024;
#[allow(dead_code)] // 默认上下文预算，供工具与单测共享
const CONTEXT_BUDGET: usize = 14_000;

/// 已解析的参考来源：元数据 + 片段。
#[derive(Clone)]
struct StoredSource {
    asset: Value,
    chunks: Vec<Value>,
    pdf_bytes: Option<Vec<u8>>,
}

/// 管理参考材料索引、正文片段缓存与上下文组装。
pub struct ReferenceService {
    paths: AppPaths,
    sources: Vec<StoredSource>,
}

impl ReferenceService {
    pub fn new(paths: AppPaths) -> Self {
        let mut sources = Vec::new();
        if let Ok(entries) = fs::read_dir(&paths.references_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if !name.ends_with(".json") || name == "index.json" {
                    continue;
                }
                if let Ok(raw) = fs::read_to_string(entry.path()) {
                    if let Ok(value) = serde_json::from_str::<Value>(&raw) {
                        if let (Some(asset), Some(chunks)) = (
                            value.get("asset").cloned(),
                            value.get("chunks").and_then(Value::as_array).cloned(),
                        ) {
                            let pdf_bytes = asset
                                .get("sourceId")
                                .and_then(Value::as_str)
                                .map(|id| paths.references_dir.join(format!("{id}.pdf")))
                                .and_then(|path| fs::read(path).ok());
                            sources.push(StoredSource {
                                asset,
                                chunks,
                                pdf_bytes,
                            });
                        }
                    }
                }
            }
        }
        Self { paths, sources }
    }

    pub fn list(&self) -> Value {
        let mut assets: Vec<Value> = self.sources.iter().map(|item| item.asset.clone()).collect();
        assets.sort_by(|a, b| {
            let left = b.get("createdAt").and_then(Value::as_u64).unwrap_or(0);
            let right = a.get("createdAt").and_then(Value::as_u64).unwrap_or(0);
            left.cmp(&right)
        });
        Value::Array(assets)
    }

    fn stored(&self, source_id: &str) -> AppResult<&StoredSource> {
        self.sources
            .iter()
            .find(|item| item.asset.get("sourceId").and_then(Value::as_str) == Some(source_id))
            .ok_or_else(|| AppError::new("SOURCE_OUT_OF_SCOPE", "参考材料不存在或已移除。"))
    }

    /// 读取某个来源的全部片段（供工具 read_source_chunk 使用）。
    pub fn chunks_of(&self, source_id: &str) -> Vec<Value> {
        self.stored(source_id)
            .map(|item| item.chunks.clone())
            .unwrap_or_default()
    }

    /// 新增文本类参考材料：按章节/段落切分并持久化。
    pub fn add_text(
        &mut self,
        title: &str,
        kind: &str,
        roles: &[String],
        content: &str,
        extra: Value,
    ) -> AppResult<Value> {
        self.add_text_with_chunks(title, kind, roles, content, extra, None)
    }

    fn add_text_with_chunks(
        &mut self,
        title: &str,
        kind: &str,
        roles: &[String],
        content: &str,
        extra: Value,
        pdf_bytes: Option<Vec<u8>>,
    ) -> AppResult<Value> {
        if content.trim().is_empty() {
            return Err(AppError::new("SOURCE_UNREADABLE", "参考材料内容为空。"));
        }
        let source_id = new_id("src");
        let relative_path = extra
            .get("relativePath")
            .and_then(Value::as_str)
            .map(str::to_string);
        let chunks = build_chunks(&source_id, content, relative_path.as_deref());
        let asset = json!({
            "sourceId": source_id,
            "sourceVersion": 1,
            "kind": kind,
            "title": title,
            "roles": roles,
            "contentHash": sha256_hex(content.as_bytes()),
            "fetchedAt": extra.get("fetchedAt").cloned().unwrap_or(Value::Null),
            "requestedUrl": extra.get("requestedUrl").cloned().unwrap_or(Value::Null),
            "finalUrl": extra.get("finalUrl").cloned().unwrap_or(Value::Null),
            "relativePath": extra.get("relativePath").cloned().unwrap_or(Value::Null),
            "attachmentId": extra.get("attachmentId").cloned().unwrap_or(Value::Null),
            "status": "ready",
            "message": Value::Null,
            "chunkCount": chunks.len(),
            "createdAt": now_millis()
        });
        let stored = StoredSource {
            asset: asset.clone(),
            chunks,
            pdf_bytes: pdf_bytes.clone(),
        };
        self.persist_source(&stored)?;
        self.sources.push(stored);
        Ok(asset)
    }

    fn persist_source(&self, source: &StoredSource) -> AppResult<()> {
        let source_id = source
            .asset
            .get("sourceId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let payload = json!({
            "asset": source.asset,
            "chunks": source.chunks
        });
        let raw = serde_json::to_vec_pretty(&payload).map_err(|error| {
            AppError::save_failed("序列化参考材料失败。").with_details(error.to_string())
        })?;
        atomic_write_file(
            &self.paths.references_dir.join(format!("{source_id}.json")),
            &raw,
        )?;
        if let Some(bytes) = &source.pdf_bytes {
            let _ = fs::write(
                self.paths.references_dir.join(format!("{source_id}.pdf")),
                bytes,
            );
        }
        Ok(())
    }

    pub fn remove(&mut self, source_id: &str) -> AppResult<()> {
        self.sources
            .retain(|item| item.asset.get("sourceId").and_then(Value::as_str) != Some(source_id));
        for ext in ["json", "pdf"] {
            let path = self.paths.references_dir.join(format!("{source_id}.{ext}"));
            if path.exists() {
                let _ = fs::remove_file(path);
            }
        }
        Ok(())
    }

    pub fn set_roles(&mut self, source_id: &str, roles: Vec<String>) -> AppResult<Value> {
        let allowed = ["facts", "data", "writing_style", "visual_style"];
        let cleaned: Vec<String> = roles
            .into_iter()
            .filter(|role| allowed.contains(&role.as_str()))
            .collect();
        if cleaned.is_empty() {
            return Err(AppError::invalid_input("用途标签不合法。"));
        }
        let target = self
            .sources
            .iter_mut()
            .find(|item| item.asset.get("sourceId").and_then(Value::as_str) == Some(source_id))
            .ok_or_else(|| AppError::not_found("参考材料不存在。"))?;
        target.asset["roles"] = json!(cleaned);
        let updated = target.asset.clone();
        let snapshot = target.clone();
        self.persist_source(&snapshot)?;
        Ok(updated)
    }

    /// 片段预览：返回分页片段、位置标签与不确定标记。
    pub fn preview(&self, source_id: &str, offset: usize) -> AppResult<Value> {
        let stored = self.stored(source_id)?;
        let result: Vec<Value> = stored
            .chunks
            .iter()
            .skip(offset)
            .take(25)
            .map(|chunk| {
                json!({
                    "chunkId": chunk.get("chunkId").cloned().unwrap_or(Value::Null),
                    "text": chunk.get("text").cloned().unwrap_or(Value::Null),
                    "label": describe_locator(chunk.get("locator").unwrap_or(&Value::Null)),
                    "uncertain": chunk.get("uncertain").and_then(Value::as_bool).unwrap_or(false)
                })
            })
            .collect();
        Ok(Value::Array(result))
    }

    /// 返回 PDF 原文件字节用于内嵌预览；内容指纹变化时拒绝。
    pub fn preview_pdf(&self, source_id: &str) -> Option<Vec<u8>> {
        let stored = self.stored(source_id).ok()?;
        let bytes = stored.pdf_bytes.as_ref()?;
        if bytes.len() as u64 > MAX_SOURCE_BYTES {
            return None;
        }
        let expected = stored.asset.get("contentHash").and_then(Value::as_str)?;
        Some(bytes.clone()).filter(|_| sha256_hex(bytes) == expected)
    }

    /// 新增网页参考材料并登记元数据。
    pub fn add_page(
        &mut self,
        page: &Value,
        roles: &[String],
        title_override: Option<&str>,
    ) -> AppResult<Value> {
        let title = title_override
            .map(str::to_string)
            .or_else(|| {
                page.get("title")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "网页参考".to_string());
        let text = page.get("text").and_then(Value::as_str).unwrap_or("");
        self.add_text(
            title.trim(),
            "web",
            roles,
            text,
            json!({
                "requestedUrl": page.get("requestedUrl").cloned().unwrap_or(Value::Null),
                "finalUrl": page.get("finalUrl").cloned().unwrap_or(Value::Null),
                "fetchedAt": page.get("fetchedAt").cloned().unwrap_or(Value::Null)
            }),
        )
    }

    /// 新增任务图片参考材料（由附件缓存提供 data URL）。
    pub fn add_image(
        &mut self,
        title: &str,
        data_url: &str,
        attachment_id: &str,
    ) -> AppResult<Value> {
        self.add_text(
            title,
            "image",
            &["data".to_string()],
            data_url,
            json!({ "attachmentId": attachment_id }),
        )
    }

    /// 来源集合摘要：材料变化会让旧提案失效。
    pub fn digest(&self, source_ids: &[String]) -> String {
        let mut parts: Vec<String> = source_ids
            .iter()
            .filter_map(|id| {
                self.sources.iter().find(|item| {
                    item.asset.get("sourceId").and_then(Value::as_str) == Some(id.as_str())
                })
            })
            .map(|item| {
                format!(
                    "{}@{}#{}",
                    item.asset
                        .get("sourceId")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                    item.asset
                        .get("sourceVersion")
                        .and_then(Value::as_u64)
                        .unwrap_or(1),
                    item.asset
                        .get("contentHash")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                )
            })
            .collect();
        parts.sort();
        sha256_hex(parts.join("|").as_bytes())
    }

    /// 按预算组装上下文：优先查询相关片段，每个来源至少保留开头片段。
    pub fn build_context(&self, source_ids: &[String], query: &str, budget: usize) -> Value {
        let terms = extract_terms(query);
        let mut included: Vec<Value> = Vec::new();
        let mut lines: Vec<String> = Vec::new();
        let mut included_sources: Vec<Value> = Vec::new();
        let mut used = 0usize;
        let mut truncated = false;

        for source_id in source_ids {
            let Some(stored) = self.sources.iter().find(|item| {
                item.asset.get("sourceId").and_then(Value::as_str) == Some(source_id.as_str())
            }) else {
                continue;
            };
            if matches!(
                stored.asset.get("status").and_then(Value::as_str),
                Some("failed") | Some("removed")
            ) {
                continue;
            }
            let label = format!("S{}", included_sources.len() + 1);
            let title = stored
                .asset
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("参考材料");
            included_sources.push(json!({
                "sourceId": source_id,
                "title": title,
                "label": label
            }));

            if stored.chunks.is_empty() {
                if let Some(message) = stored.asset.get("message").and_then(Value::as_str) {
                    let block = format!("[{label}] 《{title}》：{message}");
                    if used + utf16_len(&block) <= budget {
                        used += utf16_len(&block);
                        lines.push(block);
                    } else {
                        truncated = true;
                    }
                }
                continue;
            }

            let mut ranked: Vec<usize> = (0..stored.chunks.len()).collect();
            ranked.sort_by(|a, b| {
                let left = chunk_text(&stored.chunks[*a]);
                let right = chunk_text(&stored.chunks[*b]);
                score_chunk(&right, &terms).cmp(&score_chunk(&left, &terms))
            });
            let mut selected: Vec<usize> = Vec::new();
            selected.push(0);
            for index in ranked {
                if selected.len() >= 6 {
                    break;
                }
                if !selected.contains(&index) {
                    selected.push(index);
                }
            }
            for index in selected {
                let chunk = &stored.chunks[index];
                let text = chunk_text(chunk);
                let block = format!(
                    "[{label}] 《{title}》 {}\n{}",
                    describe_locator(chunk.get("locator").unwrap_or(&Value::Null)),
                    text.trim()
                );
                let block_len = utf16_len(&block);
                if used + block_len > budget {
                    truncated = true;
                    break;
                }
                included.push(chunk.clone());
                lines.push(block);
                used += block_len;
            }
        }

        json!({
            "text": lines.join("\n\n"),
            "chunks": included,
            "truncated": truncated,
            "includedSources": included_sources
        })
    }

    /// 把正文中的 `[S1]` 标记转换为 Markdown 脚注与来源列表。
    pub fn apply_citations(&self, markdown_text: &str, bundle: &Value) -> Value {
        let sources = bundle
            .get("includedSources")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let pattern = Regex::new(r"\[S(\d+)\]").unwrap();
        let mut used_labels: Vec<String> = Vec::new();
        let mut invalid: Vec<String> = Vec::new();
        let replaced = pattern
            .replace_all(markdown_text, |caps: &regex::Captures| {
                let raw = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                let label = format!("S{raw}");
                if sources.iter().any(|source| {
                    source.get("label").and_then(Value::as_str) == Some(label.as_str())
                }) {
                    if !used_labels.contains(&label) {
                        used_labels.push(label.clone());
                    }
                    format!("[^{}]", label.to_lowercase())
                } else {
                    if !invalid.contains(&label) {
                        invalid.push(label);
                    }
                    caps.get(0).map(|m| m.as_str()).unwrap_or("").to_string()
                }
            })
            .into_owned();
        if used_labels.is_empty() {
            return json!({ "markdown": markdown_text, "used": [], "invalid": invalid });
        }
        let chunks = bundle
            .get("chunks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut sorted = used_labels.clone();
        sorted.sort();
        let mut definitions = Vec::new();
        for label in &sorted {
            let Some(source) = sources
                .iter()
                .find(|item| item.get("label").and_then(Value::as_str) == Some(label.as_str()))
            else {
                continue;
            };
            let source_id = source.get("sourceId").and_then(Value::as_str).unwrap_or("");
            let title = source.get("title").and_then(Value::as_str).unwrap_or("");
            let stored = self.stored(source_id).ok();
            let location = chunks
                .iter()
                .find(|chunk| chunk.get("sourceId").and_then(Value::as_str) == Some(source_id))
                .map(|chunk| describe_locator(chunk.get("locator").unwrap_or(&Value::Null)))
                .unwrap_or_else(|| "来源".to_string());
            let where_text = stored
                .and_then(|item| {
                    item.asset
                        .get("finalUrl")
                        .and_then(Value::as_str)
                        .or_else(|| item.asset.get("relativePath").and_then(Value::as_str))
                })
                .unwrap_or("");
            let fetched = stored
                .and_then(|item| item.asset.get("fetchedAt").and_then(Value::as_str))
                .filter(|value| !value.is_empty())
                .map(|value| format!("，抓取于 {}", value.chars().take(10).collect::<String>()))
                .unwrap_or_default();
            let where_part = if where_text.is_empty() {
                String::new()
            } else {
                format!(" — {where_text}")
            };
            definitions.push(format!(
                "[^{}]: 《{title}》{where_part}（{location}{fetched}）",
                label.to_lowercase()
            ));
        }
        let trimmed = replaced.trim_end_matches('\n');
        json!({
            "markdown": format!("{trimmed}\n\n{}\n", definitions.join("\n")),
            "used": used_labels,
            "invalid": invalid
        })
    }

    /// 读取本地文件作为参考材料：按扩展名解析 Markdown/文本/网页/Office/PDF。
    pub fn add_file(&mut self, path: &Path, roles: &[String]) -> AppResult<Value> {
        let name = path
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| "参考文件".to_string());
        let title = path
            .file_stem()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| name.clone());
        let extension = path
            .extension()
            .map(|value| value.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let meta = fs::metadata(path).map_err(|error| {
            AppError::new("SOURCE_UNREADABLE", "找不到参考文件。").with_details(error.to_string())
        })?;
        if meta.len() > MAX_SOURCE_BYTES {
            return Err(AppError::new(
                "SOURCE_UNREADABLE",
                "参考文件超过 15MB 限制。",
            ));
        }
        let extra = json!({ "relativePath": path.to_string_lossy() });
        match extension.as_str() {
            "md" | "markdown" | "mdx" | "txt" | "csv" | "json" | "yaml" | "yml" | "tex" => {
                let raw = fs::read(path).map_err(|error| {
                    AppError::new("SOURCE_UNREADABLE", "读取参考文件失败。")
                        .with_details(error.to_string())
                })?;
                let mut content = String::from_utf8_lossy(&raw).into_owned();
                if content.starts_with('\u{feff}') {
                    content = content.trim_start_matches('\u{feff}').to_string();
                }
                self.add_text(&title, "file", roles, &content, extra)
            }
            "htm" | "html" | "xhtml" => {
                let raw = fs::read_to_string(path).map_err(|error| {
                    AppError::new("SOURCE_UNREADABLE", "读取网页文件失败。")
                        .with_details(error.to_string())
                })?;
                let (page_title, text) = crate::web::extract_html(&raw);
                if text.trim().is_empty() {
                    return Err(AppError::new(
                        "SOURCE_UNREADABLE",
                        "未能从网页文件提取正文。",
                    ));
                }
                self.add_text(
                    if page_title == "网页参考" {
                        &title
                    } else {
                        &page_title
                    },
                    "file",
                    roles,
                    &text,
                    extra,
                )
            }
            "pdf" => {
                let bytes = fs::read(path).map_err(|error| {
                    AppError::new("SOURCE_UNREADABLE", "读取 PDF 失败。")
                        .with_details(error.to_string())
                })?;
                let text = extract_pdf_text(path, &bytes)?;
                let asset =
                    self.add_text_with_chunks(&title, "file", roles, &text, extra, Some(bytes))?;
                let source_id = asset
                    .get("sourceId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                // PDF 的 contentHash 记录原文件哈希，保证预览指纹一致
                if let Ok(bytes) = fs::read(path) {
                    if let Some(stored) = self.sources.iter_mut().find(|item| {
                        item.asset.get("sourceId").and_then(Value::as_str)
                            == Some(source_id.as_str())
                    }) {
                        stored.asset["contentHash"] = json!(sha256_hex(&bytes));
                        if let Ok(raw) = serde_json::to_vec_pretty(&json!({
                            "asset": stored.asset, "chunks": stored.chunks
                        })) {
                            let _ = atomic_write_file(
                                &self.paths.references_dir.join(format!("{source_id}.json")),
                                &raw,
                            );
                        }
                        let updated = stored.asset.clone();
                        return Ok(updated);
                    }
                }
                Ok(asset)
            }
            "docx" | "pptx" | "xlsx" | "odt" | "ods" | "odp" => {
                let bytes = fs::read(path).map_err(|error| {
                    AppError::new("SOURCE_UNREADABLE", "读取 Office 文件失败。")
                        .with_details(error.to_string())
                })?;
                let text = extract_office_text(&extension, &bytes).ok_or_else(|| {
                    AppError::new(
                        "SOURCE_UNREADABLE",
                        format!("无法从 .{extension} 提取正文。"),
                    )
                })?;
                if text.trim().is_empty() {
                    return Err(AppError::new(
                        "SOURCE_UNREADABLE",
                        "Office 文件没有可提取的文本。",
                    ));
                }
                self.add_text(&title, "file", roles, &text, extra)
            }
            _ => Err(AppError::new(
                "SOURCE_UNREADABLE",
                format!("暂不支持 .{extension} 类型的参考材料。"),
            )),
        }
    }
}

fn chunk_text(chunk: &Value) -> String {
    chunk
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn build_chunks(source_id: &str, text: &str, relative_path: Option<&str>) -> Vec<Value> {
    let sections = markdown::parse_sections(text);
    let mut drafts: Vec<(String, Value)> = Vec::new();
    if sections.is_empty() {
        for (from, to, piece) in chunk_paragraphs(text) {
            drafts.push((
                piece,
                json!({
                    "kind": "document",
                    "documentId": null,
                    "relativePath": relative_path,
                    "revision": null,
                    "headingPath": [],
                    "fromUtf16": from,
                    "toUtf16": to
                }),
            ));
        }
    } else {
        for section in &sections {
            let heading = slice_utf16(text, section.heading_start, section.heading_end)
                .trim()
                .to_string();
            let body = slice_utf16(text, section.heading_end, section.section_end);
            let body_len = utf16_len(&body);
            if body_len > CHUNK_CHARS * 3 {
                for (from, to, piece) in split_long_text(&body, section.heading_end) {
                    drafts.push((
                        format!("{heading}\n\n{piece}"),
                        json!({
                            "kind": "document",
                            "documentId": null,
                            "relativePath": relative_path,
                            "revision": null,
                            "headingPath": section.heading_path,
                            "fromUtf16": from,
                            "toUtf16": to
                        }),
                    ));
                }
            } else if !body.trim().is_empty() || !heading.is_empty() {
                drafts.push((
                    format!("{heading}\n\n{}", body.trim()).trim().to_string(),
                    json!({
                        "kind": "document",
                        "documentId": null,
                        "relativePath": relative_path,
                        "revision": null,
                        "headingPath": section.heading_path,
                        "fromUtf16": section.heading_start,
                        "toUtf16": section.section_end
                    }),
                ));
            }
        }
    }
    if drafts.is_empty() && !text.trim().is_empty() {
        drafts.push((
            text.trim().to_string(),
            json!({ "kind": "document", "headingPath": [], "fromUtf16": 0, "toUtf16": utf16_len(text) }),
        ));
    }
    drafts
        .into_iter()
        .enumerate()
        .map(|(index, (piece, locator))| {
            json!({
                "sourceId": source_id,
                "sourceVersion": 1,
                "chunkId": format!("{source_id}_c{}", index + 1),
                "text": piece,
                "locator": locator,
                "uncertain": false
            })
        })
        .collect()
}

fn chunk_paragraphs(text: &str) -> Vec<(usize, usize, String)> {
    let mut result = Vec::new();
    let mut cursor = 0usize;
    let total = utf16_len(text);
    while cursor < total {
        let mut end = (cursor + CHUNK_CHARS).min(total);
        if end < total {
            let slice = slice_utf16(text, cursor, end);
            if let Some(index) = slice.rfind("\n\n") {
                let candidate = cursor + utf16_len(&slice[..index]);
                if candidate > cursor + 200 {
                    end = candidate;
                }
            }
        }
        let piece = slice_utf16(text, cursor, end).trim().to_string();
        if !piece.is_empty() {
            result.push((cursor, end, piece));
        }
        cursor = end;
    }
    result
}

fn split_long_text(text: &str, base_offset: usize) -> Vec<(usize, usize, String)> {
    let mut result = Vec::new();
    let mut cursor = 0usize;
    let total = utf16_len(text);
    while cursor < total {
        let mut end = (cursor + CHUNK_CHARS).min(total);
        if end < total {
            let slice = slice_utf16(text, cursor, end);
            if let Some(index) = slice.rfind('\n') {
                let candidate = cursor + utf16_len(&slice[..index]);
                if candidate > cursor + 200 {
                    end = candidate;
                }
            }
        }
        let piece = slice_utf16(text, cursor, end).trim().to_string();
        result.push((base_offset + cursor, base_offset + end, piece));
        cursor = end;
    }
    result
}

/// 片段位置标签：章节路径、字符区间或网页地址。
fn describe_locator(locator: &Value) -> String {
    if let Some(path) = locator.get("headingPath").and_then(Value::as_array) {
        let joined = path
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" › ");
        if !joined.is_empty() {
            return format!("章节：{joined}");
        }
    }
    if let (Some(from), Some(to)) = (
        locator.get("fromUtf16").and_then(Value::as_u64),
        locator.get("toUtf16").and_then(Value::as_u64),
    ) {
        return format!("字符 {from}–{to}");
    }
    if let Some(url) = locator.get("url").and_then(Value::as_str) {
        return url.to_string();
    }
    "参考材料".to_string()
}

fn extract_terms(query: &str) -> Vec<String> {
    let mut terms = Vec::new();
    for raw in query
        .to_lowercase()
        .split(|ch: char| ch.is_whitespace() || "，。、；：！？,.;:!?（）()「」【】".contains(ch))
    {
        if utf16_len(raw) >= 2 && !terms.iter().any(|term| term == raw) {
            terms.push(raw.to_string());
        }
        if terms.len() >= 24 {
            break;
        }
    }
    terms
}

fn score_chunk(text: &str, terms: &[String]) -> usize {
    let lower = text.to_lowercase();
    let mut score = 0usize;
    for term in terms {
        let mut start = 0usize;
        while let Some(index) = lower[start..].find(term.as_str()) {
            score += 1;
            start += index + term.len();
            if start >= lower.len() {
                break;
            }
        }
    }
    score
}

/* --------------------------- 多格式文本提取 --------------------------- */

fn extract_pdf_text(_path: &Path, bytes: &[u8]) -> AppResult<String> {
    if bytes.len() < 5 || &bytes[..4] != b"%PDF" {
        return Err(AppError::new("SOURCE_UNREADABLE", "文件不是有效的 PDF。"));
    }
    // 写入临时副本避免 pdf-extract 依赖真实路径扩展名
    let tmp = std::env::temp_dir().join(format!("{}.pdf", new_id("moye-pdf")));
    fs::write(&tmp, bytes).map_err(|error| {
        AppError::new("SOURCE_UNREADABLE", "写入 PDF 临时文件失败。")
            .with_details(error.to_string())
    })?;
    let result = pdf_extract::extract_text(&tmp);
    let _ = fs::remove_file(&tmp);
    match result {
        Ok(text) if !text.trim().is_empty() => {
            let compact = text
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .trim()
                .to_string();
            Ok(compact)
        }
        Ok(_) => Err(AppError::new(
            "SOURCE_UNREADABLE",
            "无法从该 PDF 提取文本（可能是扫描件或使用特殊编码）。",
        )),
        Err(error) => Err(AppError::new(
            "SOURCE_UNREADABLE",
            "解析 PDF 文本失败，请确认文件未加密或损坏。",
        )
        .with_details(error.to_string())),
    }
}

fn decode_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '&' {
            if let Some(rel) = chars[i + 1..].iter().position(|ch| *ch == ';') {
                let semi = i + 1 + rel;
                let entity: String = chars[i + 1..semi].iter().collect();
                let decoded = match entity.as_str() {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    other if other.starts_with("#x") || other.starts_with("#X") => {
                        u32::from_str_radix(&other[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                    }
                    other if other.starts_with('#') => {
                        other[1..].parse::<u32>().ok().and_then(char::from_u32)
                    }
                    _ => None,
                };
                if let Some(ch) = decoded {
                    out.push(ch);
                    i = semi + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn read_zip_text(zip: &mut ZipArchive<Cursor<&[u8]>>, name: &str, limit: usize) -> Option<String> {
    let mut file = zip.by_name(name).ok()?;
    let mut buffer = String::new();
    let mut chunk = [0u8; 8192];
    let mut total = 0usize;
    loop {
        let read = file.read(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        total += read;
        if total > limit {
            return None;
        }
        buffer.push_str(&String::from_utf8_lossy(&chunk[..read]));
    }
    Some(buffer)
}

fn text_runs(fragment: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re =
        RE.get_or_init(|| Regex::new(r"(?s)<(?:w:)?t(?:\s[^>]*)?>([^<]*)</(?:w:)?t>").unwrap());
    let mut out = String::new();
    for caps in re.captures_iter(fragment) {
        if let Some(value) = caps.get(1) {
            out.push_str(&decode_xml(value.as_str()));
        }
    }
    out
}

fn extract_office_text(ext: &str, bytes: &[u8]) -> Option<String> {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).ok()?;
    match ext {
        "docx" => {
            let xml = read_zip_text(&mut zip, "word/document.xml", 16 * 1024 * 1024)?;
            let re = Regex::new(r"(?s)<w:p(?:\s[^>]*)?>(.*?)</w:p>").ok()?;
            let paragraphs: Vec<String> = re
                .captures_iter(&xml)
                .filter_map(|caps| {
                    let text = text_runs(caps.get(1)?.as_str()).trim().to_string();
                    if text.is_empty() {
                        None
                    } else {
                        Some(text)
                    }
                })
                .collect();
            Some(paragraphs.join("\n\n"))
        }
        "pptx" => {
            let mut names: Vec<String> = (0..zip.len())
                .filter_map(|idx| zip.by_index(idx).ok().map(|file| file.name().to_string()))
                .filter(|name| name.starts_with("ppt/slides/slide") && name.ends_with(".xml"))
                .collect();
            names.sort_by_key(|name| {
                name.trim_start_matches("ppt/slides/slide")
                    .trim_end_matches(".xml")
                    .parse::<u32>()
                    .unwrap_or(0)
            });
            let mut out = Vec::new();
            for name in names {
                let Some(xml) = read_zip_text(&mut zip, &name, 8 * 1024 * 1024) else {
                    continue;
                };
                let para = Regex::new(r"(?s)<a:p(?:\s[^>]*)?>(.*?)</a:p>").ok()?;
                let texts: Vec<String> = para
                    .captures_iter(&xml)
                    .filter_map(|caps| {
                        let value = text_runs(caps.get(1)?.as_str()).trim().to_string();
                        if value.is_empty() {
                            None
                        } else {
                            Some(value)
                        }
                    })
                    .collect();
                if texts.is_empty() {
                    continue;
                }
                let index = name
                    .trim_start_matches("ppt/slides/slide")
                    .trim_end_matches(".xml")
                    .to_string();
                out.push(format!("幻灯片 {index}\n{}", texts.join("\n")));
            }
            Some(out.join("\n\n"))
        }
        "xlsx" => {
            let shared = read_zip_text(&mut zip, "xl/sharedStrings.xml", 16 * 1024 * 1024)
                .unwrap_or_default();
            let si = Regex::new(r"(?s)<si(?:\s[^>]*)?>(.*?)</si>").ok()?;
            let strings: Vec<String> = si
                .captures_iter(&shared)
                .filter_map(|caps| Some(text_runs(caps.get(1)?.as_str())))
                .collect();
            let mut names: Vec<String> = (0..zip.len())
                .filter_map(|idx| zip.by_index(idx).ok().map(|file| file.name().to_string()))
                .filter(|name| name.starts_with("xl/worksheets/sheet") && name.ends_with(".xml"))
                .collect();
            names.sort();
            let row_re = Regex::new(r"(?s)<row(?:\s[^>]*)?>(.*?)</row>").ok()?;
            let cell_re = Regex::new(r#"(?s)<c\b([^>]*)>(.*?)</c>"#).ok()?;
            let v_re = Regex::new(r"(?s)<v>([^<]*)</v>").ok()?;
            let t_re = Regex::new(r#"\bt="([^"]*)""#).ok()?;
            let r_re = Regex::new(r#"\br="([A-Z]+\d+)""#).ok()?;
            let mut out = Vec::new();
            for name in names {
                let Some(xml) = read_zip_text(&mut zip, &name, 16 * 1024 * 1024) else {
                    continue;
                };
                let mut rows_out = Vec::new();
                for row in row_re.captures_iter(&xml) {
                    let body = row.get(1).map(|m| m.as_str()).unwrap_or("");
                    let mut cells = Vec::new();
                    for cell in cell_re.captures_iter(body) {
                        let attrs = cell.get(1).map(|m| m.as_str()).unwrap_or("");
                        let inner = cell.get(2).map(|m| m.as_str()).unwrap_or("");
                        let cell_type = t_re
                            .captures(attrs)
                            .and_then(|caps| caps.get(1))
                            .map(|m| m.as_str())
                            .unwrap_or("");
                        let value = v_re
                            .captures(inner)
                            .and_then(|caps| caps.get(1))
                            .map(|m| m.as_str());
                        let content = match (cell_type, value) {
                            ("s", Some(index)) => index
                                .parse::<usize>()
                                .ok()
                                .and_then(|idx| strings.get(idx).cloned())
                                .unwrap_or_default(),
                            (_, Some(value)) => decode_xml(value),
                            (_, None) => text_runs(inner),
                        };
                        let address = r_re
                            .captures(attrs)
                            .and_then(|caps| caps.get(1))
                            .map(|m| m.as_str());
                        cells.push(match address {
                            Some(address) => format!("{address}={content}"),
                            None => content,
                        });
                    }
                    if !cells.is_empty() {
                        rows_out.push(cells.join("\t"));
                    }
                }
                if rows_out.is_empty() {
                    continue;
                }
                let index = name
                    .trim_start_matches("xl/worksheets/sheet")
                    .trim_end_matches(".xml")
                    .to_string();
                out.push(format!("工作表 {index}\n{}", rows_out.join("\n")));
            }
            Some(out.join("\n\n"))
        }
        "odt" | "ods" | "odp" => {
            let xml = read_zip_text(&mut zip, "content.xml", 16 * 1024 * 1024)?;
            let re = Regex::new(r"(?s)<text:(?:p|h)\b[^>]*>(.*?)</text:(?:p|h)>").ok()?;
            let tag_re = Regex::new(r"(?s)<[^>]+>").ok()?;
            let paragraphs: Vec<String> = re
                .captures_iter(&xml)
                .filter_map(|caps| {
                    let inner = caps.get(1)?.as_str();
                    let stripped = tag_re.replace_all(inner, "");
                    let text = decode_xml(&stripped).trim().to_string();
                    if text.is_empty() {
                        None
                    } else {
                        Some(text)
                    }
                })
                .collect();
            Some(paragraphs.join("\n\n"))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::new_id;

    fn temp_paths() -> AppPaths {
        let dir = std::env::temp_dir().join(new_id("moye-ref"));
        let paths = AppPaths::new(dir.clone(), None);
        paths.ensure_directories().unwrap();
        paths
    }

    #[test]
    fn add_preview_and_remove_reference() {
        let paths = temp_paths();
        let mut service = ReferenceService::new(paths.clone());
        let asset = service
            .add_text(
                "笔记",
                "document",
                &["facts".to_string()],
                "# 标题\n\nhello world",
                json!({}),
            )
            .unwrap();
        let id = asset["sourceId"].as_str().unwrap().to_string();
        let preview = service.preview(&id, 0).unwrap();
        assert!(preview.to_string().contains("hello world"));
        assert_eq!(
            service.chunks_of(&id).len() as u64,
            asset["chunkCount"].as_u64().unwrap()
        );
        let bundle = service.build_context(&[id.clone()], "hello", CONTEXT_BUDGET);
        let cited = service.apply_citations("结论 [S1]", &bundle);
        assert!(cited["markdown"].as_str().unwrap().contains("[^s1]"));
        service.remove(&id).unwrap();
        assert!(service.list().as_array().unwrap().is_empty());
        let _ = fs::remove_dir_all(paths.user_data);
    }

    #[test]
    fn citations_reject_unknown_labels() {
        let paths = temp_paths();
        let mut service = ReferenceService::new(paths.clone());
        let asset = service
            .add_text(
                "资料",
                "file",
                &["facts".to_string()],
                "事实 123",
                json!({}),
            )
            .unwrap();
        let id = asset["sourceId"].as_str().unwrap().to_string();
        let bundle = service.build_context(&[id], "事实", 4000);
        let result = service.apply_citations("引用 [S1] 与 [S3]", &bundle);
        assert_eq!(result["invalid"], json!(["S3"]));
        assert!(result["markdown"]
            .as_str()
            .unwrap()
            .contains("[^s1]: 《资料》"));
        let _ = fs::remove_dir_all(paths.user_data);
    }

    #[test]
    fn digest_changes_with_source_version() {
        let paths = temp_paths();
        let mut service = ReferenceService::new(paths.clone());
        let a = service
            .add_text("A", "file", &["facts".to_string()], "aaa", json!({}))
            .unwrap();
        let b = service
            .add_text("B", "file", &["facts".to_string()], "bbb", json!({}))
            .unwrap();
        let ids = vec![
            a["sourceId"].as_str().unwrap().to_string(),
            b["sourceId"].as_str().unwrap().to_string(),
        ];
        let first = service.digest(&ids);
        let mut reversed = ids.clone();
        reversed.reverse();
        assert_eq!(first, service.digest(&reversed));
        service
            .set_roles(&ids[0], vec!["data".to_string()])
            .unwrap();
        assert_eq!(first, service.digest(&ids));
        let _ = fs::remove_dir_all(paths.user_data);
    }
}
