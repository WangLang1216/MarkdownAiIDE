//! 任务附件服务：只接受用户主动提供的图片，校验真实文件头与大小，保存在独立缓存目录中。

use crate::documents::sniff_image;
use crate::error::{AppError, AppResult};
use crate::paths::AppPaths;
use crate::utils::{new_id, now_millis};
use base64::Engine;
use serde::Serialize;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

const MAX_IMAGE_BYTES: usize = 12 * 1024 * 1024;

/// 返回给界面的附件元数据。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub attachment_id: String,
    pub name: String,
    pub mime: String,
    pub size: usize,
    pub created_at: u64,
}

/// 管理附件缓存与索引。
pub struct AttachmentService {
    paths: AppPaths,
    items: Vec<Attachment>,
    loaded: bool,
}

impl AttachmentService {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            items: Vec::new(),
            loaded: false,
        }
    }

    pub fn load(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let Ok(entries) = fs::read_dir(&self.paths.attachments_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let meta_path = entry.path().join("meta.json");
            let Ok(raw) = fs::read_to_string(meta_path) else {
                continue;
            };
            let Ok(meta) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let Some(attachment_id) = meta.get("attachmentId").and_then(Value::as_str) else {
                continue;
            };
            let name = meta
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("图片")
                .to_string();
            let mime = meta
                .get("mime")
                .and_then(Value::as_str)
                .unwrap_or("image/png")
                .to_string();
            let size = meta.get("size").and_then(Value::as_u64).unwrap_or(0) as usize;
            let created_at = meta.get("createdAt").and_then(Value::as_u64).unwrap_or(0);
            self.items.push(Attachment {
                attachment_id: attachment_id.to_string(),
                name,
                mime,
                size,
                created_at,
            });
        }
    }

    pub fn list(&self) -> Vec<Attachment> {
        let mut items = self.items.clone();
        items.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        items.truncate(30);
        items
    }

    pub fn add_from_bytes(&mut self, name: &str, bytes: &[u8]) -> AppResult<Attachment> {
        if bytes.is_empty() {
            return Err(AppError::invalid_input("图片内容为空。"));
        }
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(AppError::invalid_input("图片超过 12MB 限制。"));
        }
        let Some((extension, mime)) = sniff_image(bytes) else {
            return Err(AppError::invalid_input(
                "仅支持 PNG、JPEG、WebP、GIF 图片。",
            ));
        };
        let attachment_id = new_id("att");
        let dir = self.paths.attachments_dir.join(&attachment_id);
        fs::create_dir_all(&dir)?;
        let file_name = format!("{}.{}", new_id("img"), extension);
        let file_path = dir.join(&file_name);
        fs::write(&file_path, bytes)?;
        let created_at = now_millis();
        let display_name: String = if name.trim().is_empty() {
            "粘贴的图片".to_string()
        } else {
            name.trim().chars().take(120).collect()
        };
        let meta = json!({
            "attachmentId": attachment_id,
            "name": display_name,
            "mime": mime,
            "size": bytes.len(),
            "createdAt": created_at,
            "filePath": file_path.to_string_lossy(),
        });
        fs::write(
            dir.join("meta.json"),
            serde_json::to_vec_pretty(&meta).unwrap_or_default(),
        )?;
        let attachment = Attachment {
            attachment_id: attachment_id.clone(),
            name: display_name,
            mime: mime.to_string(),
            size: bytes.len(),
            created_at,
        };
        self.items.push(attachment.clone());
        Ok(attachment)
    }

    pub fn data_url(&self, attachment_id: &str) -> Option<String> {
        let dir = self.paths.attachments_dir.join(attachment_id);
        let raw = fs::read_to_string(dir.join("meta.json")).ok()?;
        let meta: Value = serde_json::from_str(&raw).ok()?;
        let mime = meta
            .get("mime")
            .and_then(Value::as_str)
            .unwrap_or("image/png");
        let file_path = PathBuf::from(meta.get("filePath").and_then(Value::as_str)?);
        let bytes = fs::read(file_path).ok()?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        Some(format!("data:{mime};base64,{encoded}"))
    }

    pub fn remove(&mut self, attachment_id: &str) -> AppResult<()> {
        self.items
            .retain(|item| item.attachment_id != attachment_id);
        let dir = self.paths.attachments_dir.join(attachment_id);
        if dir.exists() {
            fs::remove_dir_all(dir)?;
        }
        Ok(())
    }
}
