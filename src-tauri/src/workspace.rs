//! 工作区服务：目录授权、真实文件树、文本搜索、文件操作与恢复区回落。
//!
//! 所有路径校验都基于真实路径，字符串前缀判断不足以阻止目录穿越与符号链接逃逸。

use crate::documents::WorkspaceOwner;
use crate::error::{AppError, AppResult};
use crate::paths::AppPaths;
use crate::utils::{
    is_path_inside, new_id, normalize_path, path_exists, path_key, read_text_document,
    resolve_inside, to_posix,
};
use base64::Engine;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

const IGNORED_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    ".svn",
    ".hg",
    "dist",
    "out",
    "build",
    "release",
    ".cache",
    ".workbuddy",
    "$RECYCLE.BIN",
    "System Volume Information",
];
const TEXT_EXTENSIONS: &[&str] = &[".md", ".markdown", ".mdx", ".txt"];
const MAX_PREVIEW_BYTES: u64 = 24 * 1024 * 1024;
const MAX_TREE_ENTRIES: usize = 5000;
const MAX_TREE_DEPTH: usize = 10;
const MAX_SEARCH_FILES: usize = 800;
const MAX_SEARCH_BYTES: u64 = 1_500_000;
const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;

/// 当前显示或活动的工作目录。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceInfo {
    pub workspace_id: String,
    pub root_path: String,
    pub name: String,
}

/// 文件树节点。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileNode {
    pub name: String,
    pub relative_path: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ext: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<FileNode>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child_count: Option<usize>,
}

/// 单个工作区的文件树结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceTree {
    pub workspace_id: String,
    pub root: FileNode,
    pub generated_at: u64,
}

/// 全部工作目录的树列表。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AllTreesResult {
    pub roots: Vec<WorkspaceRootTree>,
    pub active_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceRootTree {
    pub workspace: WorkspaceInfo,
    pub tree: WorkspaceTree,
}

/// 文本搜索命中。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSearchHit {
    pub relative_path: String,
    pub title: String,
    pub line: usize,
    pub excerpt: String,
    pub workspace_id: String,
}

/// 文件操作结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileOperationResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trashed: Option<bool>,
}

/// 工作区变更事件。
#[allow(dead_code)] // 文件监听里程碑使用
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceChangeEvent {
    pub workspace_id: String,
    pub reason: String,
    pub relative_path: String,
}

/// 图片预览结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImagePreviewData {
    pub data_url: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
}

/// 管理工作区根目录、文件树、搜索及受边界约束的文件操作。
pub struct WorkspaceService {
    paths: AppPaths,
    roots: Vec<WorkspaceInfo>,
    active_id: Option<String>,
    root_ids: std::collections::HashMap<String, String>,
}

impl WorkspaceService {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            roots: Vec::new(),
            active_id: None,
            root_ids: std::collections::HashMap::new(),
        }
    }

    pub fn get_current(&self) -> Option<WorkspaceInfo> {
        self.roots
            .iter()
            .find(|root| Some(&root.workspace_id) == self.active_id.as_ref())
            .cloned()
    }

    pub fn list_roots(&self) -> Vec<WorkspaceInfo> {
        self.roots.clone()
    }

    pub fn require_current(&self) -> AppResult<WorkspaceInfo> {
        self.get_current()
            .ok_or_else(|| AppError::out_of_scope("尚未打开工作区。"))
    }

    pub fn require_root(&self, workspace_id: Option<&str>) -> AppResult<WorkspaceInfo> {
        match workspace_id {
            Some(id) => self
                .roots
                .iter()
                .find(|root| root.workspace_id == id)
                .cloned()
                .ok_or_else(|| AppError::out_of_scope("目标工作目录已移除，请重新选择。")),
            None => self.require_current(),
        }
    }

    /// 找到包含指定绝对路径的工作目录（取最深的匹配）。
    pub fn find_root(&self, abs_path: &Path) -> Option<WorkspaceInfo> {
        let mut matched: Option<&WorkspaceInfo> = None;
        for root in &self.roots {
            if !is_path_inside(Path::new(&root.root_path), abs_path) {
                continue;
            }
            if matched
                .map(|current| root.root_path.len() > current.root_path.len())
                .unwrap_or(true)
            {
                matched = Some(root);
            }
        }
        matched.cloned()
    }

    /// 计算某绝对路径在所有工作目录中的归属信息（供文档服务定位相对路径）。
    pub fn owner_for(&self, abs_path: &Path) -> Option<WorkspaceOwner> {
        let root = self.find_root(abs_path)?;
        let root_path = PathBuf::from(&root.root_path);
        let relative = abs_path.strip_prefix(&root_path).ok()?;
        Some(WorkspaceOwner {
            workspace_id: root.workspace_id,
            relative_path: to_posix(relative),
        })
    }

    /// 切换工作区：替换全部目录。
    pub fn open(&mut self, root_path: &Path) -> AppResult<WorkspaceInfo> {
        let info = self.resolve_root_info(root_path)?;
        self.roots = vec![info.clone()];
        self.active_id = Some(info.workspace_id.clone());
        Ok(info)
    }

    /// 追加工作目录；已存在时返回原目录，存在包含关系时拒绝。
    pub fn add_root(&mut self, root_path: &Path) -> AppResult<WorkspaceInfo> {
        let info = self.resolve_root_info(root_path)?;
        if let Some(existing) = self
            .roots
            .iter()
            .find(|root| same_path_text(&root.root_path, &info.root_path))
        {
            return Ok(existing.clone());
        }
        let nested = self.roots.iter().find(|root| {
            let root_path = Path::new(&root.root_path);
            is_path_inside(root_path, Path::new(&info.root_path))
                || is_path_inside(Path::new(&info.root_path), root_path)
        });
        if let Some(nested) = nested {
            return Err(AppError::invalid_input(format!(
                "「{}」与已添加的「{}」存在包含关系，请选择其他文件夹。",
                info.name, nested.name
            )));
        }
        self.roots.push(info.clone());
        if self.active_id.is_none() {
            self.active_id = Some(info.workspace_id.clone());
        }
        Ok(info)
    }

    pub fn remove_root(&mut self, workspace_id: &str) -> Vec<WorkspaceInfo> {
        self.roots.retain(|root| root.workspace_id != workspace_id);
        if self.active_id.as_deref() == Some(workspace_id) {
            self.active_id = self.roots.first().map(|root| root.workspace_id.clone());
        }
        self.list_roots()
    }

    pub fn activate_root(&mut self, workspace_id: &str) -> Option<WorkspaceInfo> {
        let root = self
            .roots
            .iter()
            .find(|root| root.workspace_id == workspace_id)
            .cloned();
        if root.is_some() {
            self.active_id = Some(workspace_id.to_string());
        }
        root
    }

    pub fn activate_root_path(&mut self, root_path: &Path) -> Option<WorkspaceInfo> {
        let target = normalize_path(root_path);
        let root = self
            .roots
            .iter()
            .find(|root| same_path_text(&root.root_path, &target.to_string_lossy()))
            .cloned();
        if let Some(info) = &root {
            self.active_id = Some(info.workspace_id.clone());
        }
        root
    }

    /// 用一个新路径替换指定目录（示例文件区迁移）。
    #[allow(dead_code)] // 示例文件区迁移命令接入后启用
    pub fn replace_root(&mut self, old_path: &Path, new_path: &Path) -> AppResult<WorkspaceInfo> {
        let info = self.resolve_root_info(new_path)?;
        let old_text = old_path.to_string_lossy();
        if let Some(index) = self
            .roots
            .iter()
            .position(|root| same_path_text(&root.root_path, &old_text))
        {
            self.roots[index] = info.clone();
        } else {
            self.roots
                .retain(|root| !same_path_text(&root.root_path, &info.root_path));
            self.roots.push(info.clone());
        }
        if self.active_id.is_none() {
            self.active_id = Some(info.workspace_id.clone());
        }
        Ok(info)
    }

    #[allow(dead_code)] // 关闭全部工作区时调用
    pub fn close(&mut self) {
        self.roots.clear();
        self.active_id = None;
    }

    fn resolve_root_info(&mut self, root_path: &Path) -> AppResult<WorkspaceInfo> {
        let resolved = normalize_path(root_path);
        let metadata =
            fs::metadata(&resolved).map_err(|_| AppError::not_found("工作区目录不存在。"))?;
        if !metadata.is_dir() {
            return Err(AppError::not_found("工作区目录不存在。"));
        }
        let real_root =
            canonical_clean(&resolved).map_err(|_| AppError::not_found("工作区目录不存在。"))?;
        let key = path_key(&real_root);
        let known = self
            .roots
            .iter()
            .find(|root| same_path_text(&root.root_path, &real_root.to_string_lossy()))
            .map(|root| root.workspace_id.clone());
        let workspace_id = if let Some(existing) = self.root_ids.get(&key) {
            existing.clone()
        } else {
            let id = known.unwrap_or_else(|| new_id("ws"));
            self.root_ids.insert(key, id.clone());
            id
        };
        let name = real_root
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| real_root.to_string_lossy().to_string());
        Ok(WorkspaceInfo {
            workspace_id,
            root_path: real_root.to_string_lossy().to_string(),
            name,
        })
    }

    /// 扫描单个工作区并返回文件树。
    pub fn tree(&self, workspace_id: Option<&str>) -> AppResult<WorkspaceTree> {
        let workspace = self.require_root(workspace_id)?;
        let root_path = PathBuf::from(&workspace.root_path);
        let mut count = 0usize;
        let children = walk_tree(&root_path, "", 0, &mut count);
        let child_count = children.len();
        Ok(WorkspaceTree {
            workspace_id: workspace.workspace_id,
            root: FileNode {
                name: workspace.name,
                relative_path: String::new(),
                kind: "directory".to_string(),
                ext: None,
                size: None,
                updated_at: None,
                children: Some(children),
                child_count: Some(child_count),
            },
            generated_at: crate::utils::now_millis(),
        })
    }

    /// 扫描全部工作目录。
    pub fn all_trees(&self) -> AllTreesResult {
        let roots = self
            .roots
            .iter()
            .filter_map(|workspace| {
                self.tree(Some(&workspace.workspace_id))
                    .ok()
                    .map(|tree| WorkspaceRootTree {
                        workspace: workspace.clone(),
                        tree,
                    })
            })
            .collect();
        AllTreesResult {
            roots,
            active_id: self.active_id.clone(),
        }
    }

    /// 列出供搜索/Agent 使用的文本文件。
    pub fn list_text_files(
        &self,
        workspace_id: Option<&str>,
    ) -> AppResult<Vec<(String, String, u64)>> {
        let tree = self.tree(workspace_id)?;
        let mut result = Vec::new();
        fn collect(node: &FileNode, out: &mut Vec<(String, String, u64)>) {
            if node.kind == "file" {
                let ext = format!(".{}", node.ext.clone().unwrap_or_default());
                if TEXT_EXTENSIONS.contains(&ext.as_str()) {
                    out.push((
                        node.relative_path.clone(),
                        node.name.clone(),
                        node.size.unwrap_or(0),
                    ));
                }
                return;
            }
            if let Some(children) = &node.children {
                for child in children {
                    collect(child, out);
                }
            }
        }
        collect(&tree.root, &mut result);
        Ok(result)
    }

    /// 读取指定文本文件。
    pub fn read_text(&self, relative_path: &str, workspace_id: Option<&str>) -> AppResult<String> {
        let workspace = self.require_root(workspace_id)?;
        let abs = self.resolve_existing(relative_path, Some(&workspace.workspace_id))?;
        if !is_path_inside(Path::new(&workspace.root_path), &abs) {
            return Err(AppError::out_of_scope("路径超出工作区范围。"));
        }
        Ok(read_text_document(&abs)?.text)
    }

    /// 新建 Markdown/文本文件，返回规范化相对路径。
    pub fn create_file(
        &self,
        relative_path: &str,
        content: &str,
        workspace_id: Option<&str>,
    ) -> AppResult<String> {
        let workspace = self.require_root(workspace_id)?;
        let root = PathBuf::from(&workspace.root_path);
        let abs = resolve_inside(&root, relative_path)?;
        let extension = abs
            .extension()
            .map(|ext| format!(".{}", ext.to_string_lossy().to_lowercase()))
            .unwrap_or_default();
        if !TEXT_EXTENSIONS.contains(&extension.as_str()) {
            return Err(AppError::invalid_input(
                "只支持创建 Markdown 或纯文本文件。",
            ));
        }
        if let Some(parent) = abs.parent() {
            let real_parent = assert_real_path_inside(&root, parent)?;
            if !is_path_inside(&canonical_clean(&root)?, &real_parent) {
                return Err(AppError::out_of_scope("路径超出工作区范围。"));
            }
        }
        crate::utils::exclusive_write_file(&abs, content.as_bytes())?;
        Ok(to_posix(abs.strip_prefix(&root).unwrap_or(&abs)))
    }

    /// 读取工作区图片为 data URL。
    pub fn image_preview(
        &self,
        relative_path: &str,
        workspace_id: Option<&str>,
    ) -> AppResult<ImagePreviewData> {
        let workspace = self.require_root(workspace_id)?;
        let root = PathBuf::from(&workspace.root_path);
        let abs = self.resolve_existing(relative_path, Some(&workspace.workspace_id))?;
        if !is_path_inside(&root, &abs) {
            return Err(AppError::out_of_scope("图片不在工作区内。"));
        }
        let extension = abs
            .extension()
            .map(|ext| format!(".{}", ext.to_string_lossy().to_lowercase()))
            .unwrap_or_default();
        let mime = match extension.as_str() {
            ".png" => "image/png",
            ".jpg" | ".jpeg" => "image/jpeg",
            ".gif" => "image/gif",
            ".webp" => "image/webp",
            ".bmp" => "image/bmp",
            ".svg" => "image/svg+xml",
            ".avif" => "image/avif",
            _ => return Err(AppError::invalid_input("不是支持的图片格式。")),
        };
        let metadata = fs::metadata(&abs).map_err(|_| AppError::not_found("图片不存在。"))?;
        if !metadata.is_file() {
            return Err(AppError::not_found("图片不存在。"));
        }
        if metadata.len() > MAX_PREVIEW_BYTES {
            return Err(AppError::invalid_input("图片超过 24MB，无法预览。"));
        }
        let bytes = fs::read(&abs)?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        Ok(ImagePreviewData {
            data_url: format!("data:{mime};base64,{encoded}"),
            name: abs
                .file_name()
                .map(|value| value.to_string_lossy().to_string())
                .unwrap_or_default(),
            mime: mime.to_string(),
            size: metadata.len(),
        })
    }

    pub fn create_folder(&self, relative_path: &str, workspace_id: Option<&str>) -> AppResult<()> {
        let workspace = self.require_root(workspace_id)?;
        let root = PathBuf::from(&workspace.root_path);
        let abs = resolve_inside(&root, relative_path)?;
        fs::create_dir_all(abs)?;
        Ok(())
    }

    /// 重命名或移动工作区内的条目。
    pub fn rename(
        &self,
        from: &str,
        to: &str,
        workspace_id: Option<&str>,
    ) -> AppResult<FileOperationResult> {
        let workspace = self.require_root(workspace_id)?;
        let root = PathBuf::from(&workspace.root_path);
        let abs_from = self.resolve_existing(from, Some(&workspace.workspace_id))?;
        let abs_to = resolve_inside(&root, to)?;
        if path_exists(&abs_to) {
            return Err(AppError::file_exists("目标名称已存在。"));
        }
        let metadata = fs::metadata(&abs_from)?;
        if metadata.is_dir() && is_path_inside(&abs_from, abs_to.parent().unwrap_or(&abs_to)) {
            return Err(AppError::invalid_input(
                "不能把目录移动到它自己或它的子目录中。",
            ));
        }
        fs::rename(&abs_from, &abs_to).map_err(|error| {
            AppError::save_failed("重命名失败，目标文件可能被占用。")
                .with_details(error.to_string())
        })?;
        Ok(FileOperationResult {
            ok: true,
            message: None,
            relative_path: Some(to_posix(abs_to.strip_prefix(&root).unwrap_or(&abs_to))),
            trashed: None,
        })
    }

    /// 把文件或目录移动到另一个目录下（目标目录用空串表示根目录）。
    pub fn move_entry(
        &self,
        from: &str,
        to_dir: &str,
        workspace_id: Option<&str>,
    ) -> AppResult<FileOperationResult> {
        let workspace = self.require_root(workspace_id)?;
        let root = PathBuf::from(&workspace.root_path);
        let abs_from = self.resolve_existing(from, Some(&workspace.workspace_id))?;
        let trimmed = to_dir.trim_matches('/');
        let abs_dir = if trimmed.is_empty() {
            root.clone()
        } else {
            self.resolve_existing(trimmed, Some(&workspace.workspace_id))?
        };
        let dir_info =
            fs::metadata(&abs_dir).map_err(|_| AppError::invalid_input("目标不是目录。"))?;
        if !dir_info.is_dir() {
            return Err(AppError::invalid_input("目标不是目录。"));
        }
        if is_path_inside(&abs_from, &abs_dir) {
            return Err(AppError::invalid_input(
                "不能把文件或目录移动到它自己内部。",
            ));
        }
        let name = abs_from
            .file_name()
            .ok_or_else(|| AppError::invalid_input("源路径无效。"))?;
        let target = abs_dir.join(name);
        if target == abs_from {
            return Ok(FileOperationResult {
                ok: true,
                message: None,
                relative_path: Some(to_posix(abs_from.strip_prefix(&root).unwrap_or(&abs_from))),
                trashed: None,
            });
        }
        if path_exists(&target) {
            return Err(AppError::file_exists("目标目录下已有同名文件或文件夹。"));
        }
        fs::rename(&abs_from, &target).map_err(|error| {
            AppError::save_failed("移动失败，目标文件可能被占用。").with_details(error.to_string())
        })?;
        Ok(FileOperationResult {
            ok: true,
            message: None,
            relative_path: Some(to_posix(target.strip_prefix(&root).unwrap_or(&target))),
            trashed: None,
        })
    }

    /// 删除条目：优先尝试移入应用恢复区，目录仅删除空目录，绝不静默递归删除。
    pub fn remove(
        &self,
        relative_path: &str,
        workspace_id: Option<&str>,
    ) -> AppResult<FileOperationResult> {
        let workspace = self.require_root(workspace_id)?;
        let root = PathBuf::from(&workspace.root_path);
        let abs = self.resolve_existing(relative_path, Some(&workspace.workspace_id))?;
        let metadata = fs::metadata(&abs)?;
        if metadata.is_dir() {
            fs::remove_dir(&abs)
                .map_err(|_| AppError::save_failed("目录无法删除（可能非空或没有可用回收站）。"))?;
            return Ok(FileOperationResult {
                ok: true,
                message: Some(format!("已删除空目录 {relative_path}")),
                relative_path: None,
                trashed: Some(false),
            });
        }
        let ticket = new_id("del");
        let ticket_dir = self.paths.recovery_dir.join(&ticket);
        fs::create_dir_all(&ticket_dir)?;
        let file_name = abs
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".to_string());
        let backup = ticket_dir.join(&file_name);
        fs::copy(&abs, &backup)?;
        let meta = serde_json::json!({
            "ticket": ticket,
            "relativePath": to_posix(abs.strip_prefix(&root).unwrap_or(&abs)),
            "originalName": file_name,
            "deletedAt": crate::utils::now_millis(),
            "contentPath": backup.to_string_lossy(),
        });
        fs::write(ticket_dir.join("meta.json"), meta.to_string())?;
        fs::remove_file(&abs)?;
        Ok(FileOperationResult {
            ok: true,
            message: Some(format!("已移入应用恢复区（{ticket}）")),
            relative_path: None,
            trashed: Some(false),
        })
    }

    /// 全文搜索，返回行级命中。
    pub fn search(
        &self,
        query: &str,
        limit: usize,
        workspace_id: Option<&str>,
    ) -> AppResult<Vec<WorkspaceSearchHit>> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let needle = trimmed.to_lowercase();
        let targets = match workspace_id {
            Some(id) => vec![self.require_root(Some(id))?],
            None => self.roots.clone(),
        };
        let limit = limit.clamp(1, 200);
        let mut hits = Vec::new();
        for root in targets {
            if hits.len() >= limit {
                break;
            }
            let files = self.list_text_files(Some(&root.workspace_id))?;
            for (relative_path, name, size) in files.into_iter().take(MAX_SEARCH_FILES) {
                if hits.len() >= limit {
                    break;
                }
                if size > MAX_SEARCH_BYTES {
                    continue;
                }
                let Ok(abs) = resolve_inside(Path::new(&root.root_path), &relative_path) else {
                    continue;
                };
                let Ok(content) = fs::read_to_string(abs) else {
                    continue;
                };
                for (index, line) in content.lines().enumerate() {
                    if line.to_lowercase().contains(&needle) {
                        let excerpt: String = line.trim().chars().take(180).collect();
                        hits.push(WorkspaceSearchHit {
                            relative_path: relative_path.clone(),
                            title: name.clone(),
                            line: index + 1,
                            excerpt,
                            workspace_id: root.workspace_id.clone(),
                        });
                        if hits.len() >= limit {
                            break;
                        }
                    }
                }
            }
        }
        Ok(hits)
    }

    /// 解析已存在且仍在工作区内的绝对路径（防止符号链接逃逸）。
    pub fn resolve_existing(
        &self,
        relative_path: &str,
        workspace_id: Option<&str>,
    ) -> AppResult<PathBuf> {
        let workspace = self.require_root(workspace_id)?;
        let root = PathBuf::from(&workspace.root_path);
        let abs = resolve_inside(&root, relative_path)?;
        if !path_exists(&abs) {
            return Err(AppError::not_found(format!("找不到文件：{relative_path}")));
        }
        let real = canonical_clean(&abs)
            .map_err(|_| AppError::not_found(format!("找不到文件：{relative_path}")))?;
        let real_root = canonical_clean(&root)?;
        if !is_path_inside(&real_root, &real) {
            return Err(AppError::out_of_scope("路径通过符号链接指向工作区外。"));
        }
        Ok(real)
    }

    /// 恢复应用恢复区中的文件（供工作区删除恢复流程使用）。
    #[allow(dead_code)] // 工作区恢复中心接入后启用
    pub fn restore_from_recovery(
        &self,
        ticket: &str,
        relative_path: Option<&str>,
        workspace_id: Option<&str>,
    ) -> AppResult<String> {
        let workspace = self.require_root(workspace_id)?;
        let root = PathBuf::from(&workspace.root_path);
        let ticket_dir = self.paths.recovery_dir.join(ticket);
        if !ticket_dir.is_dir() {
            return Err(AppError::not_found("恢复记录不存在。"));
        }
        let meta_raw = fs::read_to_string(ticket_dir.join("meta.json"))
            .map_err(|_| AppError::not_found("恢复记录不存在。"))?;
        let meta: serde_json::Value = serde_json::from_str(&meta_raw)
            .map_err(|_| AppError::new("SOURCE_UNREADABLE", "恢复记录损坏。"))?;
        let original_rel = meta
            .get("relativePath")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        let target_rel = relative_path.unwrap_or(original_rel);
        let abs = resolve_inside(&root, target_rel)?;
        if path_exists(&abs) {
            return Err(AppError::new(
                "RECOVERY_CONFLICT",
                "原位置已有同名文件，请选择新的名称。",
            ));
        }
        let content_path = meta
            .get("contentPath")
            .and_then(|value| value.as_str())
            .ok_or_else(|| AppError::not_found("恢复记录缺少文件。"))?;
        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(content_path, &abs)?;
        Ok(to_posix(abs.strip_prefix(&root).unwrap_or(&abs)))
    }
}

fn walk_tree(abs_dir: &Path, rel_dir: &str, depth: usize, count: &mut usize) -> Vec<FileNode> {
    if depth > MAX_TREE_DEPTH || *count > MAX_TREE_ENTRIES {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(abs_dir) else {
        return Vec::new();
    };
    let mut nodes = Vec::new();
    for entry in entries.flatten() {
        if *count > MAX_TREE_ENTRIES {
            break;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() && (name.starts_with('.') || IGNORED_DIRS.contains(&name.as_str())) {
            continue;
        }
        if IGNORED_DIRS.contains(&name.as_str()) {
            continue;
        }
        let abs = entry.path();
        let rel = if rel_dir.is_empty() {
            name.clone()
        } else {
            format!("{rel_dir}/{name}")
        };
        if file_type.is_dir() {
            let children = walk_tree(&abs, &rel, depth + 1, count);
            let child_count = children.len();
            nodes.push(FileNode {
                name,
                relative_path: rel,
                kind: "directory".to_string(),
                ext: None,
                size: None,
                updated_at: None,
                children: Some(children),
                child_count: Some(child_count),
            });
            *count += 1;
        } else if file_type.is_file() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.len() > MAX_FILE_BYTES {
                continue;
            }
            let ext = Path::new(&name)
                .extension()
                .map(|value| value.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let updated_at = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_millis() as u64);
            nodes.push(FileNode {
                name,
                relative_path: rel,
                kind: "file".to_string(),
                ext: Some(ext),
                size: Some(metadata.len()),
                updated_at,
                children: None,
                child_count: None,
            });
            *count += 1;
        }
    }
    nodes.sort_by(|a, b| {
        if a.kind != b.kind {
            return if a.kind == "directory" {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }
        a.name.to_lowercase().cmp(&b.name.to_lowercase())
    });
    nodes
}

/// 规范化真实路径并去掉 Windows 的 `\\?\` 扩展前缀。
pub fn canonical_clean(path: &Path) -> std::io::Result<PathBuf> {
    let real = fs::canonicalize(path)?;
    let text = real.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return Ok(PathBuf::from(format!(r"\\{rest}")));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return Ok(PathBuf::from(rest));
    }
    Ok(real)
}

fn assert_real_path_inside(root: &Path, target: &Path) -> AppResult<PathBuf> {
    let real_root = canonical_clean(root)?;
    let mut probe = target.to_path_buf();
    for _ in 0..12 {
        if let Ok(real) = canonical_clean(&probe) {
            if !is_path_inside(&real_root, &real) {
                return Err(AppError::out_of_scope("路径通过符号链接指向工作区外。"));
            }
            return Ok(real);
        }
        match probe.parent() {
            Some(parent) if parent != probe => probe = parent.to_path_buf(),
            _ => break,
        }
    }
    Ok(target.to_path_buf())
}

fn same_path_text(a: &str, b: &str) -> bool {
    let left = normalize_path(Path::new(a)).to_string_lossy().to_string();
    let right = normalize_path(Path::new(b)).to_string_lossy().to_string();
    if cfg!(windows) {
        left.eq_ignore_ascii_case(&right)
    } else {
        left == right
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service() -> (WorkspaceService, AppPaths, PathBuf) {
        let dir = std::env::temp_dir().join(new_id("moye-ws"));
        let paths = AppPaths::new(dir.clone(), None);
        paths.ensure_directories().unwrap();
        let root = dir.join("项目");
        fs::create_dir_all(root.join("子目录")).unwrap();
        fs::write(root.join("readme.md"), "# Hello\nworld\n").unwrap();
        let service = WorkspaceService::new(paths.clone());
        (service, paths, root)
    }

    #[test]
    fn tree_and_search_respect_boundaries() {
        let (mut service, paths, root) = service();
        let info = service.open(&root).unwrap();
        assert_eq!(info.name, "项目");
        let tree = service.tree(None).unwrap();
        let children = tree.root.children.unwrap();
        assert_eq!(children[0].name, "子目录");
        let hits = service.search("hello", 10, None).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line, 1);
        assert!(service.create_file("../escape.md", "", None).is_err());
        let _ = fs::remove_dir_all(paths.user_data);
    }

    #[test]
    fn file_operations_move_and_recovery_fallback() {
        let (mut service, paths, root) = service();
        service.open(&root).unwrap();
        let renamed = service.rename("readme.md", "notes.md", None).unwrap();
        assert_eq!(renamed.relative_path.as_deref(), Some("notes.md"));
        let moved = service.move_entry("notes.md", "子目录", None).unwrap();
        assert_eq!(moved.relative_path.as_deref(), Some("子目录/notes.md"));
        let removed = service.remove("子目录/notes.md", None).unwrap();
        assert_eq!(removed.trashed, Some(false));
        let _ = fs::remove_dir_all(paths.user_data);
    }
}
