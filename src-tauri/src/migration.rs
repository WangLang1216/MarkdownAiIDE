//! 应用标识变更（cn.moye.markdownide → cn.xiaopengyou.markdownide）后的一次性数据迁移。
//!
//! Windows 上 Tauri 的数据分布在两处：
//! - `%APPDATA%\cn.xiaopengyou.markdownide`：应用数据（设置、会话、凭据文件、示例工作区等）
//! - `%LOCALAPPDATA%\cn.xiaopengyou.markdownide`：WebView2 用户数据（localStorage、IndexedDB 等）
//!
//! 迁移采用“复制缺失文件 + 完成标记”的方式：不覆盖新目录已有文件、不删除旧目录，
//! 复制完成后在目标目录写入标记文件，之后启动不再重复。旧目录保留作为回滚备份。
//! 必须在 Tauri 创建窗口（WebView2）之前调用。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const LEGACY_IDENTIFIER: &str = "cn.moye.markdownide";
const CURRENT_IDENTIFIER: &str = "cn.xiaopengyou.markdownide";
const MARKER_FILE: &str = ".migrated-from-moye";

/// 迁移全部旧标识目录，失败只记录错误，不阻塞启动（下次启动会重试）。
pub fn migrate_legacy_data() {
    for (old, new) in legacy_dirs() {
        if let Err(error) = migrate_dir(&old, &new, &["cache"]) {
            eprintln!(
                "[migration] 迁移数据目录失败（{} → {}）：{error}",
                old.display(),
                new.display()
            );
        }
    }
}

/// 列出需要迁移的（旧目录, 新目录）对。
fn legacy_dirs() -> Vec<(PathBuf, PathBuf)> {
    let mut pairs = Vec::new();

    #[cfg(windows)]
    {
        for base in [std::env::var_os("APPDATA"), std::env::var_os("LOCALAPPDATA")] {
            if let Some(base) = base {
                let base = PathBuf::from(base);
                pairs.push((
                    base.join(LEGACY_IDENTIFIER),
                    base.join(CURRENT_IDENTIFIER),
                ));
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            let base = home.join("Library").join("Application Support");
            pairs.push((base.join(LEGACY_IDENTIFIER), base.join(CURRENT_IDENTIFIER)));
            // WKWebView 的站点数据按 bundle id 存放
            let webkit = home.join("Library").join("WebKit");
            pairs.push((webkit.join(LEGACY_IDENTIFIER), webkit.join(CURRENT_IDENTIFIER)));
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
        if let Some(base) = base {
            pairs.push((base.join(LEGACY_IDENTIFIER), base.join(CURRENT_IDENTIFIER)));
        }
    }

    pairs
}

/// 把 `old` 中缺失的内容复制到 `new`，全部成功后写入迁移完成标记。
/// `skip` 中的顶层目录不复制（如可重建的 cache）。
fn migrate_dir(old: &Path, new: &Path, skip: &[&str]) -> io::Result<()> {
    if !old.is_dir() {
        return Ok(());
    }
    let marker = new.join(MARKER_FILE);
    if marker.exists() {
        return Ok(());
    }
    fs::create_dir_all(new)?;
    copy_missing(old, new, skip, true)?;
    fs::write(&marker, format!("migrated from {LEGACY_IDENTIFIER}\n"))?;
    Ok(())
}

/// 递归复制缺失文件；目标已存在的文件保持不动，避免覆盖新版本写入的数据。
fn copy_missing(from: &Path, to: &Path, skip: &[&str], top_level: bool) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == MARKER_FILE {
            continue;
        }
        if top_level {
            let text = name.to_string_lossy();
            if skip.iter().any(|item| *item == text) {
                continue;
            }
        }
        let file_type = entry.file_type()?;
        let target = to.join(&name);
        if file_type.is_dir() {
            fs::create_dir_all(&target)?;
            copy_missing(&entry.path(), &target, skip, false)?;
        } else if file_type.is_file() {
            if !target.exists() {
                fs::copy(entry.path(), &target)?;
            }
        }
        // 符号链接等其他类型直接跳过，避免复制到应用数据目录之外
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::new_id;

    fn temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(new_id(prefix));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn migrates_missing_files_and_skips_cache() {
        let root = temp_dir("moye-migrate");
        let old = root.join(LEGACY_IDENTIFIER);
        let new = root.join(CURRENT_IDENTIFIER);
        fs::create_dir_all(old.join("sessions")).unwrap();
        fs::create_dir_all(old.join("cache")).unwrap();
        fs::create_dir_all(&new).unwrap();
        fs::write(old.join("settings.json"), "old").unwrap();
        fs::write(old.join("sessions/a.md"), "draft").unwrap();
        fs::write(old.join("cache/big.bin"), "cache").unwrap();
        fs::write(new.join("settings.json"), "new").unwrap();

        migrate_dir(&old, &new, &["cache"]).unwrap();

        assert_eq!(fs::read_to_string(new.join("settings.json")).unwrap(), "new");
        assert_eq!(fs::read_to_string(new.join("sessions/a.md")).unwrap(), "draft");
        assert!(!new.join("cache").exists());
        assert!(new.join(MARKER_FILE).exists());

        // 迁移完成后再出现的旧文件不应被再次复制
        fs::write(old.join("sessions/late.md"), "late").unwrap();
        migrate_dir(&old, &new, &["cache"]).unwrap();
        assert!(!new.join("sessions/late.md").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_old_dir_is_noop() {
        let root = temp_dir("moye-migrate-empty");
        let new = root.join(CURRENT_IDENTIFIER);
        migrate_dir(&root.join(LEGACY_IDENTIFIER), &new, &["cache"]).unwrap();
        assert!(!new.exists());
        let _ = fs::remove_dir_all(&root);
    }
}
