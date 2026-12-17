//! 参考材料服务（基础版）：保存用户显式导入的文本/Markdown/文稿材料与片段预览。
//!
//! PDF/DOCX/网页正文抽取与浏览器渲染属于路线 A 的后续里程碑；未支持的类型会返回
//! 明确的 `SOURCE_UNREADABLE` 错误，不会静默丢弃。

use crate::error::{AppError, AppResult};
use crate::paths::AppPaths;
use crate::utils::{atomic_write_file, new_id, now_millis, sha256_hex};
use serde_json::{json, Value};
use std::fs;

const CHUNK_CHARS: usize = 1200;

/// 管理参考材料索引、正文缓存与片段读取。
pub struct ReferenceService {
    paths: AppPaths,
    items: Vec<Value>,
}

impl ReferenceService {
    pub fn new(paths: AppPaths) -> Self {
        let items = fs::read_to_string(paths.references_dir.join("index.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<Value>>(&raw).ok())
            .unwrap_or_default();
        Self { paths, items }
    }

    pub fn list(&self) -> Value {
        Value::Array(self.items.clone())
    }

    fn persist(&self) -> AppResult<()> {
        let raw = serde_json::to_vec_pretty(&self.items).map_err(|error| {
            AppError::save_failed("序列化参考材料失败。").with_details(error.to_string())
        })?;
        atomic_write_file(&self.paths.references_dir.join("index.json"), &raw)
    }

    fn content_path(&self, source_id: &str) -> std::path::PathBuf {
        self.paths.references_dir.join(format!("{source_id}.txt"))
    }

    /// 新增文本类参考材料并切分片段索引。
    pub fn add_text(
        &mut self,
        title: &str,
        kind: &str,
        roles: &[String],
        content: &str,
        extra: Value,
    ) -> AppResult<Value> {
        if content.trim().is_empty() {
            return Err(AppError::new("SOURCE_UNREADABLE", "参考材料内容为空。"));
        }
        let source_id = new_id("src");
        let source_version = 1u64;
        let content_hash = sha256_hex(content.as_bytes());
        let chunk_count = split_chunks(content).len();
        let path = self.content_path(&source_id);
        fs::write(&path, content)?;
        let mut asset = json!({
            "sourceId": source_id,
            "sourceVersion": source_version,
            "kind": kind,
            "title": title,
            "roles": roles,
            "contentHash": content_hash,
            "fetchedAt": null,
            "requestedUrl": extra.get("requestedUrl").cloned().unwrap_or(Value::Null),
            "finalUrl": extra.get("finalUrl").cloned().unwrap_or(Value::Null),
            "relativePath": extra.get("relativePath").cloned().unwrap_or(Value::Null),
            "attachmentId": extra.get("attachmentId").cloned().unwrap_or(Value::Null),
            "status": "ready",
            "message": null,
            "chunkCount": chunk_count,
            "createdAt": now_millis()
        });
        if let Some(object) = extra.as_object() {
            if let Some(asset_obj) = asset.as_object_mut() {
                for (key, value) in object {
                    if matches!(
                        key.as_str(),
                        "relativePath" | "attachmentId" | "requestedUrl" | "finalUrl"
                    ) {
                        continue;
                    }
                    if key == "status" || key == "message" {
                        asset_obj.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        self.items.push(asset.clone());
        self.persist()?;
        Ok(asset)
    }

    pub fn remove(&mut self, source_id: &str) -> AppResult<()> {
        self.items
            .retain(|item| item.get("sourceId").and_then(Value::as_str) != Some(source_id));
        let path = self.content_path(source_id);
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        self.persist()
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
            .items
            .iter_mut()
            .find(|item| item.get("sourceId").and_then(Value::as_str) == Some(source_id))
            .ok_or_else(|| AppError::not_found("参考材料不存在。"))?;
        target["roles"] = json!(cleaned);
        let updated = target.clone();
        self.persist()?;
        Ok(updated)
    }

    pub fn preview(&self, source_id: &str, offset: usize) -> AppResult<Value> {
        if !self
            .items
            .iter()
            .any(|item| item.get("sourceId").and_then(Value::as_str) == Some(source_id))
        {
            return Err(AppError::not_found("参考材料不存在。"));
        }
        let raw = fs::read_to_string(self.content_path(source_id))
            .map_err(|_| AppError::new("SOURCE_UNREADABLE", "参考材料正文缺失。"))?;
        let chunks = split_chunks(&raw);
        let result = chunks
            .into_iter()
            .enumerate()
            .skip(offset)
            .take(4)
            .map(|(index, text)| {
                json!({
                    "chunkId": format!("{source_id}_c{}", index + 1),
                    "text": text,
                    "label": format!("片段 {}", index + 1),
                    "uncertain": false
                })
            })
            .collect::<Vec<_>>();
        Ok(Value::Array(result))
    }

    pub fn preview_pdf(&self, _source_id: &str) -> Option<Vec<u8>> {
        None
    }

    /// 读取文本文件作为参考材料（PDF/DOCX 等二进制格式明确拒绝）。
    pub fn add_file(&mut self, path: &std::path::Path, roles: &[String]) -> AppResult<Value> {
        let name = path
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| "参考文件".to_string());
        let extension = path
            .extension()
            .map(|value| value.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if !matches!(extension.as_str(), "md" | "markdown" | "mdx" | "txt") {
            return Err(AppError::new(
                "SOURCE_UNREADABLE",
                "Tauri 分支暂只接入 Markdown/纯文本参考材料，PDF/DOCX 等解析待补齐。",
            ));
        }
        let content = fs::read_to_string(path).map_err(|error| {
            AppError::new("SOURCE_UNREADABLE", "读取参考文件失败。").with_details(error.to_string())
        })?;
        let title = path
            .file_stem()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or(name);
        self.add_text(
            &title,
            "file",
            roles,
            &content,
            json!({ "relativePath": path.to_string_lossy() }),
        )
    }
}

fn split_chunks(text: &str) -> Vec<String> {
    let characters = text.chars().collect::<Vec<_>>();
    if characters.is_empty() {
        return Vec::new();
    }
    characters
        .chunks(CHUNK_CHARS)
        .map(|chunk| chunk.iter().collect())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::new_id;

    #[test]
    fn add_preview_and_remove_reference() {
        let dir = std::env::temp_dir().join(new_id("moye-ref"));
        let paths = AppPaths::new(dir.clone(), None);
        paths.ensure_directories().unwrap();
        let mut service = ReferenceService::new(paths.clone());
        let asset = service
            .add_text(
                "笔记",
                "document",
                &["facts".to_string()],
                "hello world",
                json!({}),
            )
            .unwrap();
        let id = asset["sourceId"].as_str().unwrap().to_string();
        let preview = service.preview(&id, 0).unwrap();
        assert_eq!(preview[0]["text"], "hello world");
        service.remove(&id).unwrap();
        assert!(service.list().as_array().unwrap().is_empty());
        let _ = fs::remove_dir_all(paths.user_data);
    }
}
