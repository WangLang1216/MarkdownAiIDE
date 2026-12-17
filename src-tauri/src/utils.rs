//! 文件读写与指纹工具。
//!
//! 与 Electron 版 `src/main/utils/fs.ts` 保持同一语义：UTF-8、BOM/EOL 往返、
//! 原子保存、工作区相对路径越界防护。绝对路径只在主进程内部使用。

use crate::error::{AppError, AppResult};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;

/// 按文本读取的单个文件大小上限（20MB）。
pub const MAX_TEXT_FILE_BYTES: u64 = 20 * 1024 * 1024;

/// 计算 SHA-256 十六进制摘要。
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// 生成带前缀的本地唯一标识，例如 `doc_<16 hex>`。
pub fn new_id(prefix: &str) -> String {
    let raw = Uuid::new_v4().simple().to_string();
    format!("{prefix}_{}", &raw[..16])
}

/// 当前 Unix 毫秒时间戳。
pub fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// 统一为正斜杠，便于跨平台比较与展示。
pub fn to_posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// 路径比较键：Windows 忽略大小写。
pub fn path_key(path: &Path) -> String {
    let resolved = normalize_path(path);
    let text = to_posix(&resolved);
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// 逻辑归一化路径（不访问磁盘）。
pub fn normalize_path(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

/// 判断 `child` 是否位于 `parent` 目录内（含自身）。
pub fn is_path_inside(parent: &Path, child: &Path) -> bool {
    let parent = normalize_path(parent);
    let child = normalize_path(child);
    let parent_text = path_key(&parent);
    let child_text = path_key(&child);
    child_text == parent_text
        || child_text.starts_with(&format!("{}/", parent_text.trim_end_matches('/')))
}

/// 将工作区相对路径解析为绝对路径，拒绝绝对路径与 `..` 越界。
pub fn resolve_inside(root: &Path, relative_path: &str) -> AppResult<PathBuf> {
    if relative_path.trim().is_empty() {
        return Err(AppError::invalid_input("路径不能为空。"));
    }
    let candidate = Path::new(relative_path);
    if candidate.is_absolute() || relative_path.starts_with('/') || relative_path.starts_with('\\')
    {
        return Err(AppError::out_of_scope("请使用工作区相对路径。"));
    }
    let mut target = root.to_path_buf();
    for component in candidate.components() {
        match component {
            Component::Normal(part) => target.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(AppError::out_of_scope("路径超出工作区范围。"));
            }
        }
    }
    if !is_path_inside(root, &target) {
        return Err(AppError::out_of_scope("路径超出工作区范围。"));
    }
    Ok(target)
}

/// 磁盘换行风格。
pub fn detect_eol(text: &str) -> String {
    let mut crlf = 0usize;
    let mut lf = 0usize;
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\r' && index + 1 < bytes.len() && bytes[index + 1] == b'\n' {
            crlf += 1;
            index += 2;
            continue;
        }
        if bytes[index] == b'\n' {
            lf += 1;
        }
        index += 1;
    }
    if crlf == 0 && lf == 0 {
        "lf".to_string()
    } else if crlf > 0 && lf > 0 {
        "mixed".to_string()
    } else if crlf > 0 {
        "crlf".to_string()
    } else {
        "lf".to_string()
    }
}

/// 统一正文换行符为编辑器使用的 LF。
pub fn normalize_to_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// 读取 UTF-8 文本并识别 BOM、换行风格及原始字节指纹。
#[derive(Debug, Clone)]
pub struct ReadTextResult {
    pub text: String,
    pub has_bom: bool,
    pub eol: String,
    pub fingerprint: String,
    #[allow(dead_code)] // 保留磁盘字节数，供状态栏/诊断扩展
    pub size: u64,
}

pub fn read_text_document(abs_path: &Path) -> AppResult<ReadTextResult> {
    read_text_document_with_limit(abs_path, MAX_TEXT_FILE_BYTES)
}

pub fn read_text_document_with_limit(abs_path: &Path, max_bytes: u64) -> AppResult<ReadTextResult> {
    let metadata = fs::metadata(abs_path).map_err(|_| AppError::not_found("文件不存在。"))?;
    if !metadata.is_file() {
        return Err(AppError::not_found("目标不是文件。"));
    }
    if metadata.len() > max_bytes {
        return Err(AppError::invalid_input(format!(
            "文件超过 {}MB，暂不支持在编辑器中打开。",
            max_bytes / 1024 / 1024
        )));
    }
    let bytes = fs::read(abs_path).map_err(|error| {
        AppError::new("SOURCE_UNREADABLE", "读取文件失败。").with_details(error.to_string())
    })?;
    let has_bom = bytes.len() >= 3 && bytes[0] == 0xef && bytes[1] == 0xbb && bytes[2] == 0xbf;
    let raw = if has_bom { &bytes[3..] } else { &bytes[..] };
    let text = String::from_utf8_lossy(raw).into_owned();
    Ok(ReadTextResult {
        eol: detect_eol(&text),
        text,
        has_bom,
        fingerprint: sha256_hex(&bytes),
        size: metadata.len(),
    })
}

/// 按记录的风格转换落盘字节（LF/CRLF 与 UTF-8 BOM）。
pub fn to_disk_bytes(text: &str, eol: &str, has_bom: bool) -> Vec<u8> {
    let mut output = if eol == "crlf" {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text.replace("\r\n", "\n")
    };
    if has_bom {
        output = format!("\u{feff}{output}");
    }
    output.into_bytes()
}

/// 原子写入：同目录临时文件 + fsync + rename。
pub fn atomic_write_file(abs_path: &Path, data: &[u8]) -> AppResult<()> {
    let dir = abs_path
        .parent()
        .ok_or_else(|| AppError::save_failed("目标路径无效。"))?;
    fs::create_dir_all(dir)
        .map_err(|error| AppError::save_failed("创建目录失败。").with_details(error.to_string()))?;
    let tmp = dir.join(format!(
        ".{}.mdide.tmp",
        &Uuid::new_v4().simple().to_string()[..8]
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&tmp);
        return Err(AppError::save_failed("写入临时文件失败。").with_details(error.to_string()));
    }
    if let Err(error) = fs::rename(&tmp, abs_path) {
        let _ = fs::remove_file(&tmp);
        return Err(
            AppError::save_failed("写入目标文件失败，请检查文件锁或磁盘权限。")
                .with_details(error.to_string()),
        );
    }
    Ok(())
}

/// 排他创建文件，避免“先检查后写入”的竞态。
pub fn exclusive_write_file(abs_path: &Path, data: &[u8]) -> AppResult<()> {
    if let Some(dir) = abs_path.parent() {
        fs::create_dir_all(dir)?;
    }
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(abs_path)
    {
        Ok(mut file) => file.write_all(data).map_err(AppError::from),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(AppError::file_exists("目标位置已存在同名文件。"))
        }
        Err(error) => Err(AppError::save_failed("创建文件失败。").with_details(error.to_string())),
    }
}

/// 读取文件前若干字节，用于图片头嗅探。
#[allow(dead_code)] // 大文件头部嗅探扩展预留
pub fn read_prefix(abs_path: &Path, length: usize) -> AppResult<Vec<u8>> {
    let mut file = fs::File::open(abs_path)?;
    let mut buffer = vec![0u8; length];
    let read = file.read(&mut buffer)?;
    buffer.truncate(read);
    Ok(buffer)
}

/// 判断路径是否存在（不区分文件或目录）。
pub fn path_exists(abs_path: &Path) -> bool {
    abs_path.exists()
}

/// 递归复制目录（用于工作区根目录迁移等本地操作）。
#[allow(dead_code)] // 示例文件区迁移命令接入后启用
pub fn copy_dir_recursive(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eol_detection_handles_mixed_and_bom() {
        assert_eq!(detect_eol("a\nb\n"), "lf");
        assert_eq!(detect_eol("a\r\nb\r\n"), "crlf");
        assert_eq!(detect_eol("a\r\nb\n"), "mixed");
        let bytes = to_disk_bytes("a\nb", "crlf", true);
        assert!(bytes.starts_with(&[0xef, 0xbb, 0xbf]));
        assert!(bytes.ends_with(b"a\r\nb"));
    }

    #[test]
    fn resolve_inside_rejects_traversal_and_absolute() {
        let root = Path::new("/workspace/demo");
        assert!(resolve_inside(root, "../secret.md").is_err());
        assert!(resolve_inside(root, "C:/Windows/win.ini").is_err());
        assert!(resolve_inside(root, "notes/a.md").is_ok());
    }

    #[test]
    fn path_inside_treats_sibling_prefix_as_outside() {
        assert!(is_path_inside(Path::new("/a/b"), Path::new("/a/b/c.md")));
        assert!(!is_path_inside(Path::new("/a/b"), Path::new("/a/bc/d.md")));
    }
}
