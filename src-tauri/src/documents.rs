//! 文稿服务：会话、版本同步、保存、磁盘冲突、草稿恢复与图片资产。
//!
//! 与 Electron 版 `src/main/documents/service.ts` 保持相同的数据模型：
//! 磁盘编码固定 UTF-8，内存统一 LF，保存时按原始风格还原 CRLF 与 BOM。

use crate::error::{AppError, AppResult};
use crate::utils::{
    atomic_write_file, new_id, normalize_to_lf, now_millis, path_key, read_text_document,
    sha256_hex, to_disk_bytes, to_posix,
};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const TEXT_EXTENSIONS: &[&str] = &[".md", ".markdown", ".mdx", ".txt"];
const MAX_OPEN_DOCUMENTS: usize = 30;
const RECOVERY_TTL_MS: u64 = 3 * 24 * 3600 * 1000;

/// 暴露给渲染端的文稿快照（不含绝对路径）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentSnapshot {
    pub document_id: String,
    pub workspace_id: Option<String>,
    pub relative_path: Option<String>,
    pub title: String,
    pub revision: u64,
    pub text: String,
    pub content_hash: String,
    pub dirty: bool,
    pub disk_fingerprint: Option<String>,
    pub eol: String,
    pub has_bom: bool,
    pub exists_on_disk: bool,
    pub attached: bool,
}

/// 保存结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveResult {
    pub status: String,
    pub snapshot: DocumentSnapshot,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub converted_images: Option<usize>,
}

/// 保存时检测到的磁盘冲突信息（同时用于事件广播）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskConflictInfo {
    pub document_id: String,
    pub disk_hash: String,
    pub session_hash: String,
    pub message: String,
}

/// 保存操作返回：结果与可能的冲突。
pub struct SaveOutcome {
    pub result: SaveResult,
    pub conflict: Option<DiskConflictInfo>,
}

/// 恢复草稿条目。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryEntry {
    pub document_id: String,
    pub title: String,
    pub relative_path: Option<String>,
    pub saved_at: u64,
    pub size: usize,
}

/// 恢复草稿落盘结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecoveryFile {
    document_id: String,
    title: String,
    abs_path: Option<String>,
    relative_path: Option<String>,
    workspace_id: Option<String>,
    text: String,
    eol: String,
    has_bom: bool,
    saved_at: u64,
    revision: u64,
    disk_fingerprint: Option<String>,
}

/// 插入图片后返回给编辑器的引用。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InsertedImage {
    pub relative_path: String,
    pub alt: String,
    pub name: String,
    pub size: usize,
}

/// 未落盘文稿选图时返回的 base64 数据。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PickedImageData {
    pub name: String,
    pub mime: String,
    pub size: usize,
    pub data_url: String,
}

/// 与工作区的归属关系。
#[derive(Debug, Clone)]
pub struct WorkspaceOwner {
    pub workspace_id: String,
    pub relative_path: String,
}

/// 内存中的单个文稿会话。
#[derive(Debug, Clone)]
struct DocumentSession {
    document_id: String,
    workspace_id: Option<String>,
    abs_path: Option<PathBuf>,
    relative_path: Option<String>,
    title: String,
    text: String,
    eol: String,
    has_bom: bool,
    disk_fingerprint: Option<String>,
    exists_on_disk: bool,
    attached: bool,
    revision: u64,
    content_hash: String,
    last_saved_hash: String,
    opened_at: u64,
    dirty: bool,
}

impl DocumentSession {
    fn snapshot(&self) -> DocumentSnapshot {
        DocumentSnapshot {
            document_id: self.document_id.clone(),
            workspace_id: self.workspace_id.clone(),
            relative_path: self.relative_path.clone(),
            title: self.title.clone(),
            revision: self.revision,
            text: self.text.clone(),
            content_hash: self.content_hash.clone(),
            dirty: self.dirty,
            disk_fingerprint: self.disk_fingerprint.clone(),
            eol: self.eol.clone(),
            has_bom: self.has_bom,
            exists_on_disk: self.exists_on_disk,
            attached: self.attached,
        }
    }

    fn apply_text(&mut self, text: &str) -> bool {
        let normalized = normalize_to_lf(text);
        if normalized == self.text {
            self.dirty = self.content_hash != self.last_saved_hash;
            return false;
        }
        self.text = normalized;
        self.content_hash = sha256_hex(self.text.as_bytes());
        self.revision += 1;
        self.dirty = self.content_hash != self.last_saved_hash;
        true
    }

    fn mark_saved(&mut self, fingerprint: String) {
        self.disk_fingerprint = Some(fingerprint);
        self.exists_on_disk = true;
        self.last_saved_hash = self.content_hash.clone();
        self.dirty = false;
    }

    fn mark_reloaded(&mut self, text: &str, eol: &str, has_bom: bool, fingerprint: Option<String>) {
        self.text = normalize_to_lf(text);
        self.content_hash = sha256_hex(self.text.as_bytes());
        self.last_saved_hash = self.content_hash.clone();
        self.eol = eol.to_string();
        self.has_bom = has_bom;
        self.disk_fingerprint = fingerprint.clone();
        self.exists_on_disk = fingerprint.is_some();
        self.dirty = false;
        self.revision += 1;
    }

    fn relocate(&mut self, abs: PathBuf, owner: Option<WorkspaceOwner>) {
        self.title = abs
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| self.title.clone());
        self.abs_path = Some(abs);
        match owner {
            Some(owner) => {
                self.workspace_id = Some(owner.workspace_id);
                self.relative_path = Some(owner.relative_path);
            }
            None => {
                self.workspace_id = None;
                self.relative_path = None;
            }
        }
        self.revision += 1;
    }
}

/// 维护文稿会话、保存冲突与恢复草稿。
pub struct DocumentService {
    sessions: HashMap<String, DocumentSession>,
    open_order: Vec<String>,
    by_path: HashMap<String, String>,
}

impl Default for DocumentService {
    fn default() -> Self {
        Self::new()
    }
}

impl DocumentService {
    pub fn new() -> Self {
        Self {
            sessions: HashMap::new(),
            open_order: Vec::new(),
            by_path: HashMap::new(),
        }
    }

    pub fn get_abs_path(&self, document_id: &str) -> Option<PathBuf> {
        self.sessions
            .get(document_id)
            .and_then(|session| session.abs_path.clone())
    }

    pub fn has_path(&self, document_id: &str) -> AppResult<bool> {
        let session = self.session(document_id)?;
        Ok(session.abs_path.is_some())
    }

    pub fn default_save_name(&self, document_id: &str) -> AppResult<String> {
        Ok(self.session(document_id)?.title.clone())
    }

    /// 返回已附加到界面的文稿列表（按用户排序 / 打开顺序）。
    pub fn list_open(&self) -> Vec<DocumentSnapshot> {
        let mut sessions = self
            .sessions
            .values()
            .filter(|session| session.attached)
            .collect::<Vec<_>>();
        sessions.sort_by_key(|session| {
            let order = self
                .open_order
                .iter()
                .position(|id| *id == session.document_id)
                .unwrap_or(usize::MAX);
            (order, session.opened_at)
        });
        sessions
            .into_iter()
            .map(DocumentSession::snapshot)
            .collect()
    }

    pub fn reorder_open(&mut self, ids: &[String]) {
        let known = self
            .sessions
            .values()
            .filter(|session| session.attached)
            .map(|session| session.document_id.clone())
            .collect::<Vec<_>>();
        let mut order = Vec::new();
        for id in ids {
            if known.contains(id) && !order.contains(id) {
                order.push(id.clone());
            }
        }
        for id in known {
            if !order.contains(&id) {
                order.push(id);
            }
        }
        self.open_order = order;
    }

    fn session(&self, document_id: &str) -> AppResult<&DocumentSession> {
        self.sessions
            .get(document_id)
            .ok_or_else(|| AppError::not_found("文档会话不存在或已关闭。"))
    }

    fn session_mut(&mut self, document_id: &str) -> AppResult<&mut DocumentSession> {
        self.sessions
            .get_mut(document_id)
            .ok_or_else(|| AppError::not_found("文档会话不存在或已关闭。"))
    }

    /// 按绝对路径打开或复用会话。
    pub fn open_path(
        &mut self,
        abs_path: &Path,
        attached: bool,
        owner: Option<WorkspaceOwner>,
    ) -> AppResult<DocumentSnapshot> {
        let resolved = crate::utils::normalize_path(abs_path);
        let extension = resolved
            .extension()
            .map(|ext| format!(".{}", ext.to_string_lossy().to_lowercase()))
            .unwrap_or_default();
        if !TEXT_EXTENSIONS.contains(&extension.as_str()) {
            return Err(AppError::invalid_input(
                "目前只支持打开 Markdown 与纯文本文件。",
            ));
        }
        let key = path_key(&resolved);
        if let Some(existing_id) = self.by_path.get(&key).cloned() {
            if let Some(existing) = self.sessions.get_mut(&existing_id) {
                if attached {
                    existing.attached = true;
                    existing.opened_at = now_millis();
                    if !self.open_order.contains(&existing_id) {
                        self.open_order.push(existing_id.clone());
                    }
                }
                return Ok(existing.snapshot());
            }
        }
        if self.list_open().len() >= MAX_OPEN_DOCUMENTS {
            return Err(AppError::invalid_input(format!(
                "同时打开的文档不能超过 {MAX_OPEN_DOCUMENTS} 个。"
            )));
        }
        let disk = read_text_document(&resolved)?;
        let text = normalize_to_lf(&disk.text);
        let content_hash = sha256_hex(text.as_bytes());
        let document_id = new_id("doc");
        let title = resolved
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "未命名文稿.md".to_string());
        let (workspace_id, relative_path) = match owner {
            Some(owner) => (Some(owner.workspace_id), Some(owner.relative_path)),
            None => (None, None),
        };
        let session = DocumentSession {
            document_id: document_id.clone(),
            workspace_id,
            abs_path: Some(resolved.clone()),
            relative_path,
            title,
            text,
            eol: disk.eol,
            has_bom: disk.has_bom,
            disk_fingerprint: Some(disk.fingerprint),
            exists_on_disk: true,
            attached,
            revision: 1,
            content_hash: content_hash.clone(),
            last_saved_hash: content_hash,
            opened_at: now_millis(),
            dirty: false,
        };
        let snapshot = session.snapshot();
        self.by_path.insert(key, document_id.clone());
        self.sessions.insert(document_id.clone(), session);
        if attached {
            self.open_order.push(document_id);
        }
        Ok(snapshot)
    }

    /// 创建未落盘的新文稿。
    pub fn new_document(
        &mut self,
        workspace_id: Option<String>,
        title: Option<String>,
        content: Option<String>,
    ) -> AppResult<DocumentSnapshot> {
        if self.list_open().len() >= MAX_OPEN_DOCUMENTS {
            return Err(AppError::invalid_input(format!(
                "同时打开的文档不能超过 {MAX_OPEN_DOCUMENTS} 个。"
            )));
        }
        let text = normalize_to_lf(&content.unwrap_or_default());
        let document_id = new_id("doc");
        let content_hash = sha256_hex(text.as_bytes());
        let session = DocumentSession {
            document_id: document_id.clone(),
            workspace_id,
            abs_path: None,
            relative_path: None,
            title: title
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "未命名文稿.md".to_string()),
            text,
            eol: "lf".to_string(),
            has_bom: false,
            disk_fingerprint: None,
            exists_on_disk: false,
            attached: true,
            revision: 1,
            content_hash: content_hash.clone(),
            last_saved_hash: String::new(),
            opened_at: now_millis(),
            dirty: !content_hash.is_empty() && content_hash != sha256_hex(b""),
        };
        let snapshot = session.snapshot();
        self.sessions.insert(document_id.clone(), session);
        self.open_order.push(document_id);
        Ok(snapshot)
    }

    pub fn snapshot(&self, document_id: &str) -> AppResult<DocumentSnapshot> {
        Ok(self.session(document_id)?.snapshot())
    }

    /// 渲染端推送最新文本；revision 不匹配说明存在乱序或旧请求。
    pub fn update(
        &mut self,
        document_id: &str,
        text: &str,
        base_revision: u64,
        sessions_dir: &Path,
    ) -> AppResult<DocumentSnapshot> {
        let session = self.session_mut(document_id)?;
        if base_revision != session.revision {
            return Err(AppError::new(
                "REVISION_CONFLICT",
                format!(
                    "文档版本已变化（当前 {}，收到 {base_revision}）。",
                    session.revision
                ),
            ));
        }
        session.apply_text(text);
        let snapshot = session.snapshot();
        let dirty = snapshot.dirty;
        if dirty {
            if let Some(current) = self.sessions.get(document_id) {
                let _ = self.write_recovery(current, sessions_dir);
            }
        } else {
            let _ = self.clear_recovery(&snapshot.document_id, sessions_dir);
        }
        Ok(snapshot)
    }

    /// 让用户选择新路径后绑定会话（不写盘）。
    pub fn bind_save_path(
        &mut self,
        document_id: &str,
        target: &Path,
        owner: Option<WorkspaceOwner>,
    ) -> AppResult<()> {
        let target = crate::utils::normalize_path(target);
        let old_path = self.session(document_id)?.abs_path.clone();
        if let Some(old) = old_path {
            self.by_path.remove(&path_key(&old));
        }
        let session = self.session_mut(document_id)?;
        session.relocate(target.clone(), owner);
        self.by_path
            .insert(path_key(&target), document_id.to_string());
        Ok(())
    }

    /// 保存正文；`force` 为 true 时忽略磁盘冲突。
    pub fn save(
        &mut self,
        document_id: &str,
        force: bool,
        sessions_dir: &Path,
    ) -> AppResult<SaveOutcome> {
        let Some((abs_path, text, eol, has_bom, fingerprint, content_hash)) = ({
            let session = self.session(document_id)?;
            session.abs_path.clone().map(|abs| {
                (
                    abs,
                    session.text.clone(),
                    session.eol.clone(),
                    session.has_bom,
                    session.disk_fingerprint.clone(),
                    session.content_hash.clone(),
                )
            })
        }) else {
            let snapshot = self.session(document_id)?.snapshot();
            return Ok(SaveOutcome {
                result: SaveResult {
                    status: "failed".to_string(),
                    snapshot,
                    message: Some("尚未选择保存位置。".to_string()),
                    converted_images: None,
                },
                conflict: None,
            });
        };
        if !force {
            if let Some(fingerprint) = fingerprint {
                if let Ok(disk) = read_text_document(&abs_path) {
                    if disk.fingerprint != fingerprint && normalize_to_lf(&disk.text) != text {
                        let conflict = DiskConflictInfo {
                            document_id: document_id.to_string(),
                            disk_hash: disk.fingerprint,
                            session_hash: content_hash,
                            message: "磁盘文件已被外部修改，请选择重新载入或覆盖。".to_string(),
                        };
                        let snapshot = self.session(document_id)?.snapshot();
                        return Ok(SaveOutcome {
                            result: SaveResult {
                                status: "conflict".to_string(),
                                snapshot,
                                message: Some(conflict.message.clone()),
                                converted_images: None,
                            },
                            conflict: Some(conflict),
                        });
                    }
                }
            }
        }
        let bytes = to_disk_bytes(&text, &eol, has_bom);
        match atomic_write_file(&abs_path, &bytes) {
            Ok(()) => {
                let saved_snapshot = {
                    let session = self.session_mut(document_id)?;
                    session.mark_saved(sha256_hex(&bytes));
                    session.snapshot()
                };
                let _ = self.clear_recovery(document_id, sessions_dir);
                Ok(SaveOutcome {
                    result: SaveResult {
                        status: "saved".to_string(),
                        snapshot: saved_snapshot,
                        message: None,
                        converted_images: None,
                    },
                    conflict: None,
                })
            }
            Err(error) => {
                let snapshot = self.session(document_id)?.snapshot();
                Ok(SaveOutcome {
                    result: SaveResult {
                        status: "failed".to_string(),
                        snapshot,
                        message: Some(error.message),
                        converted_images: None,
                    },
                    conflict: None,
                })
            }
        }
    }

    /// 另存到指定路径并写入当前正文。
    pub fn save_as_to_path(
        &mut self,
        document_id: &str,
        target: &Path,
        owner: Option<WorkspaceOwner>,
        sessions_dir: &Path,
    ) -> AppResult<SaveOutcome> {
        self.bind_save_path(document_id, target, owner)?;
        let session = self.session_mut(document_id)?;
        let abs_path = session.abs_path.clone().expect("save path bound");
        let bytes = to_disk_bytes(&session.text, &session.eol, session.has_bom);
        match atomic_write_file(&abs_path, &bytes) {
            Ok(()) => {
                session.mark_saved(sha256_hex(&bytes));
                let snapshot = session.snapshot();
                let _ = self.clear_recovery(document_id, sessions_dir);
                Ok(SaveOutcome {
                    result: SaveResult {
                        status: "saved".to_string(),
                        snapshot,
                        message: None,
                        converted_images: None,
                    },
                    conflict: None,
                })
            }
            Err(error) => {
                let snapshot = session.snapshot();
                Ok(SaveOutcome {
                    result: SaveResult {
                        status: "failed".to_string(),
                        snapshot,
                        message: Some(error.message),
                        converted_images: None,
                    },
                    conflict: None,
                })
            }
        }
    }

    /// 按用户选择重载磁盘内容或覆盖保存。
    pub fn resolve_conflict_reload(
        &mut self,
        document_id: &str,
        sessions_dir: &Path,
    ) -> AppResult<DocumentSnapshot> {
        let session = self.session_mut(document_id)?;
        let abs_path = session
            .abs_path
            .clone()
            .ok_or_else(|| AppError::not_found("文稿尚未保存到磁盘。"))?;
        let disk = read_text_document(&abs_path)?;
        session.mark_reloaded(&disk.text, &disk.eol, disk.has_bom, Some(disk.fingerprint));
        let snapshot = session.snapshot();
        let _ = self.clear_recovery(document_id, sessions_dir);
        Ok(snapshot)
    }

    /// 关闭会话并清理恢复草稿。
    pub fn close(&mut self, document_id: &str, sessions_dir: &Path) -> AppResult<()> {
        let Some((dirty, abs_path, snapshot_session)) =
            self.sessions.get_mut(document_id).map(|session| {
                session.attached = false;
                (session.dirty, session.abs_path.clone(), session.clone())
            })
        else {
            return Ok(());
        };
        if !dirty {
            self.sessions.remove(document_id);
            if let Some(abs) = abs_path {
                self.by_path.remove(&path_key(&abs));
            }
            let _ = self.clear_recovery(document_id, sessions_dir);
        } else {
            let _ = self.write_recovery(&snapshot_session, sessions_dir);
        }
        self.open_order.retain(|id| id != document_id);
        Ok(())
    }

    /// 检查磁盘外部变更；无本地修改时自动重载，有修改时返回冲突。
    #[allow(dead_code)] // 窗口聚焦/工作区监听接入后启用
    pub fn check_external(&mut self, document_id: &str) -> Option<DiskConflictInfo> {
        let session = self.sessions.get_mut(document_id)?;
        let abs_path = session.abs_path.clone()?;
        let disk = read_text_document(&abs_path).ok();
        let Some(disk) = disk else {
            session.exists_on_disk = false;
            return None;
        };
        if session.disk_fingerprint.as_deref() == Some(disk.fingerprint.as_str()) {
            return None;
        }
        if session.dirty {
            return Some(DiskConflictInfo {
                document_id: document_id.to_string(),
                disk_hash: disk.fingerprint,
                session_hash: session.content_hash.clone(),
                message: "检测到外部修改，同时本地有未保存内容。".to_string(),
            });
        }
        session.mark_reloaded(&disk.text, &disk.eol, disk.has_bom, Some(disk.fingerprint));
        None
    }

    /// 工作区文件重命名/移动后同步已打开会话的路径。
    pub fn handle_renamed(
        &mut self,
        root: &Path,
        workspace_id: Option<&str>,
        from_rel: &str,
        to_rel: &str,
    ) {
        let ids = self.sessions.keys().cloned().collect::<Vec<_>>();
        for id in ids {
            let Some((old_abs, next_abs, next_rel, owner_workspace)) =
                self.sessions.get(&id).and_then(|session| {
                    let rel = session.relative_path.clone()?;
                    if let Some(expected) = workspace_id {
                        if session.workspace_id.as_deref() != Some(expected) {
                            return None;
                        }
                    }
                    if !(rel == from_rel || rel.starts_with(&format!("{from_rel}/"))) {
                        return None;
                    }
                    let next_rel = format!("{to_rel}{}", &rel[from_rel.len()..]);
                    let next_abs = root.join(next_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
                    Some((
                        session.abs_path.clone(),
                        next_abs,
                        next_rel,
                        session.workspace_id.clone().unwrap_or_default(),
                    ))
                })
            else {
                continue;
            };
            if let Some(old) = old_abs {
                self.by_path.remove(&path_key(&old));
            }
            if let Some(session) = self.sessions.get_mut(&id) {
                session.relocate(
                    next_abs.clone(),
                    Some(WorkspaceOwner {
                        workspace_id: owner_workspace,
                        relative_path: next_rel,
                    }),
                );
            }
            self.by_path.insert(path_key(&next_abs), id);
        }
    }

    /// 工作区整目录迁移（示例文件区位置变更）后重定位会话。
    #[allow(dead_code)] // 示例文件区迁移命令接入后启用
    pub fn relocate_workspace_root(
        &mut self,
        from_root: &Path,
        to_root: &Path,
        new_owner: impl Fn(&Path) -> Option<WorkspaceOwner>,
    ) -> Vec<String> {
        let mut changed = Vec::new();
        let ids = self.sessions.keys().cloned().collect::<Vec<_>>();
        for id in ids {
            let Some((old_abs, next_abs)) = self.sessions.get(&id).and_then(|session| {
                let abs = session.abs_path.clone()?;
                if !crate::utils::is_path_inside(from_root, &abs) {
                    return None;
                }
                let rel = abs.strip_prefix(from_root).unwrap_or(&abs).to_path_buf();
                Some((abs, to_root.join(rel)))
            }) else {
                continue;
            };
            self.by_path.remove(&path_key(&old_abs));
            let owner = new_owner(&next_abs);
            if let Some(session) = self.sessions.get_mut(&id) {
                session.relocate(next_abs.clone(), owner);
            }
            self.by_path.insert(path_key(&next_abs), id.clone());
            changed.push(id);
        }
        changed
    }

    /* ------------------------------ 草稿恢复 ------------------------------ */

    fn recovery_path(sessions_dir: &Path, document_id: &str) -> PathBuf {
        sessions_dir.join(format!("{document_id}.json"))
    }

    fn write_recovery(&self, session: &DocumentSession, sessions_dir: &Path) -> AppResult<()> {
        let payload = RecoveryFile {
            document_id: session.document_id.clone(),
            title: session.title.clone(),
            abs_path: session
                .abs_path
                .as_ref()
                .map(|path| path.to_string_lossy().to_string()),
            relative_path: session.relative_path.clone(),
            workspace_id: session.workspace_id.clone(),
            text: session.text.clone(),
            eol: session.eol.clone(),
            has_bom: session.has_bom,
            saved_at: now_millis(),
            revision: session.revision,
            disk_fingerprint: session.disk_fingerprint.clone(),
        };
        let raw = serde_json::to_vec(&payload).map_err(|error| {
            AppError::save_failed("序列化恢复草稿失败。").with_details(error.to_string())
        })?;
        atomic_write_file(
            &Self::recovery_path(sessions_dir, &session.document_id),
            &raw,
        )
    }

    fn clear_recovery(&self, document_id: &str, sessions_dir: &Path) -> AppResult<()> {
        let path = Self::recovery_path(sessions_dir, document_id);
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    /// 列出可恢复的未保存草稿（过滤超过三天的记录）。
    pub fn recovery_list(&self, sessions_dir: &Path) -> Vec<RecoveryEntry> {
        let mut entries = Vec::new();
        let Ok(read_dir) = fs::read_dir(sessions_dir) else {
            return entries;
        };
        for entry in read_dir.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(parsed) = serde_json::from_str::<RecoveryFile>(&raw) else {
                continue;
            };
            if self
                .sessions
                .get(&parsed.document_id)
                .map(|session| session.attached)
                .unwrap_or(false)
            {
                continue;
            }
            if now_millis().saturating_sub(parsed.saved_at) > RECOVERY_TTL_MS {
                continue;
            }
            let size = fs::metadata(&path)
                .map(|meta| meta.len() as usize)
                .unwrap_or(parsed.text.len());
            entries.push(RecoveryEntry {
                document_id: parsed.document_id,
                title: parsed.title,
                relative_path: parsed.relative_path,
                saved_at: parsed.saved_at,
                size,
            });
        }
        entries.sort_by(|a, b| b.saved_at.cmp(&a.saved_at));
        entries
    }

    /// 从恢复记录重建会话。
    pub fn recovery_restore(
        &mut self,
        document_id: &str,
        sessions_dir: &Path,
    ) -> AppResult<DocumentSnapshot> {
        let raw = fs::read_to_string(Self::recovery_path(sessions_dir, document_id))
            .map_err(|_| AppError::not_found("恢复草稿不存在。"))?;
        let parsed: RecoveryFile = serde_json::from_str(&raw)
            .map_err(|_| AppError::new("SOURCE_UNREADABLE", "恢复草稿损坏。"))?;
        if let Some(existing) = self.sessions.get_mut(document_id) {
            existing.attached = true;
            existing.opened_at = now_millis();
            let snapshot = existing.snapshot();
            if !self.open_order.contains(&snapshot.document_id) {
                self.open_order.push(snapshot.document_id.clone());
            }
            return Ok(snapshot);
        }
        let abs_path = parsed.abs_path.map(PathBuf::from);
        let disk = abs_path
            .as_ref()
            .and_then(|path| read_text_document(path).ok());
        let text = normalize_to_lf(&parsed.text);
        let content_hash = sha256_hex(text.as_bytes());
        let last_saved_hash = disk
            .as_ref()
            .map(|item| sha256_hex(normalize_to_lf(&item.text).as_bytes()))
            .unwrap_or_default();
        let mut session = DocumentSession {
            document_id: parsed.document_id.clone(),
            workspace_id: parsed.workspace_id.clone(),
            abs_path: abs_path.clone(),
            relative_path: parsed.relative_path.clone(),
            title: parsed.title.clone(),
            text,
            eol: parsed.eol.clone(),
            has_bom: parsed.has_bom,
            disk_fingerprint: parsed
                .disk_fingerprint
                .clone()
                .or_else(|| disk.as_ref().map(|item| item.fingerprint.clone())),
            exists_on_disk: disk.is_some(),
            attached: true,
            revision: parsed.revision.max(1),
            content_hash,
            last_saved_hash,
            opened_at: now_millis(),
            dirty: true,
        };
        session.dirty = true;
        let snapshot = session.snapshot();
        if let Some(abs) = abs_path {
            self.by_path
                .insert(path_key(&abs), session.document_id.clone());
        }
        self.open_order.push(session.document_id.clone());
        self.sessions.insert(session.document_id.clone(), session);
        Ok(snapshot)
    }

    pub fn recovery_discard(&self, document_id: &str, sessions_dir: &Path) -> AppResult<()> {
        self.clear_recovery(document_id, sessions_dir)
    }

    /* ------------------------------ 图片资产 ------------------------------ */

    /// 把图片写入文稿同级资源目录，返回相对文稿的 POSIX 路径。
    pub fn save_image(
        &mut self,
        document_id: Option<&str>,
        name: &str,
        bytes: &[u8],
        assets_folder: &str,
    ) -> AppResult<InsertedImage> {
        if bytes.is_empty() {
            return Err(AppError::invalid_input("图片内容为空。"));
        }
        if bytes.len() > 12 * 1024 * 1024 {
            return Err(AppError::invalid_input("图片超过 12MB 限制。"));
        }
        let Some((extension, _mime)) = sniff_image(bytes) else {
            return Err(AppError::invalid_input(
                "仅支持 PNG、JPEG、WebP、GIF 图片。",
            ));
        };
        let assets_folder = assets_folder.to_string();
        let root = match document_id {
            Some(id) => {
                let session = self.session(id)?;
                let Some(abs) = session.abs_path.as_ref() else {
                    return Err(AppError::invalid_input(
                        "请先保存文稿，图片会放在文稿同级的资源目录。",
                    ));
                };
                abs.parent()
                    .ok_or_else(|| AppError::invalid_input("文稿路径无效。"))?
                    .to_path_buf()
            }
            None => return Err(AppError::invalid_input("请先打开文稿，再插入图片。")),
        };
        let target_dir = assets_folder
            .split('/')
            .filter(|segment| !segment.is_empty())
            .fold(root.clone(), |acc, segment| acc.join(segment));
        fs::create_dir_all(&target_dir)?;
        let digest = sha256_hex(bytes);
        let safe_name = sanitize_image_name(name);
        let file_name = format!("{}-{}.{}", &digest[..8], safe_name, extension);
        let target = target_dir.join(&file_name);
        if !target.exists() {
            fs::write(&target, bytes)?;
        }
        let relative_path = to_posix(target.strip_prefix(&root).unwrap_or(&target));
        let alt = Path::new(name)
            .file_stem()
            .map(|stem| stem.to_string_lossy().replace(['[', ']'], " "))
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "图片".to_string());
        Ok(InsertedImage {
            relative_path,
            alt,
            name: file_name,
            size: bytes.len(),
        })
    }
}

/// 根据文件头识别图片格式，返回扩展名与 MIME。
pub fn sniff_image(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.len() >= 8 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some(("png", "image/png"));
    }
    if bytes.len() >= 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff {
        return Some(("jpg", "image/jpeg"));
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(("webp", "image/webp"));
    }
    if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        return Some(("gif", "image/gif"));
    }
    None
}

fn sanitize_image_name(name: &str) -> String {
    let cleaned = name
        .chars()
        .map(|character| {
            if character.is_control()
                || matches!(
                    character,
                    '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
                )
            {
                '-'
            } else {
                character
            }
        })
        .collect::<String>();
    let trimmed = cleaned.trim().trim_matches('.').to_string();
    if trimmed.is_empty() {
        "image".to_string()
    } else {
        trimmed.chars().take(60).collect()
    }
}

/// 把本地图片路径（data URL 或相对路径）内联为 data URL。
pub fn inline_images(
    document_id: &str,
    urls: &[String],
    service: &DocumentService,
) -> AppResult<HashMap<String, String>> {
    let session = service.session(document_id)?;
    let base_dir = session
        .abs_path
        .as_ref()
        .and_then(|path| path.parent())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let mut result = HashMap::new();
    for url in urls.iter().take(100) {
        if url.starts_with("data:") {
            result.insert(url.clone(), url.clone());
            continue;
        }
        let decoded = percent_decode(url);
        let relative = decoded.split(['?', '#']).next().unwrap_or(&decoded);
        let candidate = if Path::new(relative).is_absolute() {
            PathBuf::from(relative)
        } else {
            base_dir.join(relative)
        };
        let Ok(bytes) = fs::read(&candidate) else {
            continue;
        };
        let Some((_, mime)) = sniff_image(&bytes) else {
            continue;
        };
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        result.insert(url.clone(), format!("data:{mime};base64,{encoded}"));
    }
    Ok(result)
}

/// 未保存文稿选图时读取为 data URL。
pub fn pick_image_data(path: &Path) -> AppResult<PickedImageData> {
    let bytes = fs::read(path)?;
    if bytes.len() > 12 * 1024 * 1024 {
        return Err(AppError::invalid_input("图片超过 12MB 限制。"));
    }
    let Some((_, mime)) = sniff_image(&bytes) else {
        return Err(AppError::invalid_input(
            "仅支持 PNG、JPEG、WebP、GIF 图片。",
        ));
    };
    let name = path
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| "image.png".to_string());
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(PickedImageData {
        name,
        mime: mime.to_string(),
        size: bytes.len(),
        data_url: format!("data:{mime};base64,{encoded}"),
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::AppPaths;

    fn workspace() -> (AppPaths, PathBuf) {
        let dir = std::env::temp_dir().join(new_id("moye-docs"));
        let paths = AppPaths::new(dir.clone(), None);
        paths.ensure_directories().unwrap();
        let docs = dir.join("workspace");
        fs::create_dir_all(&docs).unwrap();
        (paths, docs)
    }

    #[test]
    fn open_update_save_roundtrip_preserves_crlf_and_bom() {
        let (paths, docs) = workspace();
        let file = docs.join("笔记.md");
        fs::write(&file, b"\xef\xbb\xbf# title\r\nbody\r\n").unwrap();
        let mut service = DocumentService::new();
        let snapshot = service.open_path(&file, true, None).unwrap();
        assert_eq!(snapshot.text, "# title\nbody\n");
        assert_eq!(snapshot.eol, "crlf");
        assert!(snapshot.has_bom);
        assert!(!snapshot.dirty);
        let updated = service
            .update(
                &snapshot.document_id,
                "# title\nchanged\n",
                1,
                &paths.sessions_dir,
            )
            .unwrap();
        assert!(updated.dirty);
        let outcome = service
            .save(&snapshot.document_id, false, &paths.sessions_dir)
            .unwrap();
        assert_eq!(outcome.result.status, "saved");
        let disk = fs::read(&file).unwrap();
        assert!(disk.starts_with(&[0xef, 0xbb, 0xbf]));
        assert!(disk.ends_with(b"changed\r\n"));
        let _ = fs::remove_dir_all(paths.user_data);
    }

    #[test]
    fn update_rejects_stale_revision() {
        let (paths, docs) = workspace();
        let file = docs.join("a.md");
        fs::write(&file, "hello").unwrap();
        let mut service = DocumentService::new();
        let snapshot = service.open_path(&file, true, None).unwrap();
        let error = service
            .update(&snapshot.document_id, "x", 99, &paths.sessions_dir)
            .unwrap_err();
        assert_eq!(error.code, "REVISION_CONFLICT");
        let _ = fs::remove_dir_all(paths.user_data);
    }

    #[test]
    fn save_detects_external_disk_change() {
        let (paths, docs) = workspace();
        let file = docs.join("conflict.md");
        fs::write(&file, "v1").unwrap();
        let mut service = DocumentService::new();
        let snapshot = service.open_path(&file, true, None).unwrap();
        fs::write(&file, "external").unwrap();
        let outcome = service
            .save(&snapshot.document_id, false, &paths.sessions_dir)
            .unwrap();
        assert_eq!(outcome.result.status, "conflict");
        assert!(outcome.conflict.is_some());
        let _ = fs::remove_dir_all(paths.user_data);
    }
}
