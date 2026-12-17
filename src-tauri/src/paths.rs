//! 应用数据目录：所有可写状态集中在用户数据目录下，文稿仍是普通磁盘文件。

use std::fs;
use std::path::{Path, PathBuf};

/// 应用运行期使用的全部路径。
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub user_data: PathBuf,
    pub settings_file: PathBuf,
    pub providers_file: PathBuf,
    pub styles_file: PathBuf,
    pub secrets_file: PathBuf,
    pub sessions_dir: PathBuf,
    pub changes_dir: PathBuf,
    pub recovery_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub themes_dir: PathBuf,
    pub attachments_dir: PathBuf,
    pub references_dir: PathBuf,
    pub predictions_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub demo_workspace: PathBuf,
    #[allow(dead_code)] // 文件关联图标重写里程碑使用
    pub md_icons_dir: PathBuf,
}

impl AppPaths {
    /// 基于应用数据目录计算全部子路径（不创建目录）。
    pub fn new(user_data: PathBuf, resource_dir: Option<&Path>) -> Self {
        let md_icons_dir = resource_dir
            .map(|dir| dir.join("md-icons"))
            .unwrap_or_else(|| user_data.join("md-icons"));
        Self {
            settings_file: user_data.join("settings.json"),
            providers_file: user_data.join("providers.json"),
            styles_file: user_data.join("styles.json"),
            secrets_file: user_data.join("secrets").join("secrets.json"),
            sessions_dir: user_data.join("sessions"),
            changes_dir: user_data.join("changes"),
            recovery_dir: user_data.join("recovery"),
            logs_dir: user_data.join("logs"),
            themes_dir: user_data.join("themes"),
            attachments_dir: user_data.join("attachments"),
            references_dir: user_data.join("references"),
            predictions_dir: user_data.join("predictions"),
            cache_dir: user_data.join("cache"),
            demo_workspace: user_data.join("示例工作区"),
            md_icons_dir,
            user_data,
        }
    }

    /// 首次启动时创建必需目录。
    pub fn ensure_directories(&self) -> std::io::Result<()> {
        let dirs = [
            self.user_data.clone(),
            self.sessions_dir.clone(),
            self.changes_dir.clone(),
            self.recovery_dir.clone(),
            self.logs_dir.clone(),
            self.themes_dir.clone(),
            self.attachments_dir.clone(),
            self.references_dir.clone(),
            self.predictions_dir.clone(),
            self.cache_dir.clone(),
            self.demo_workspace.clone(),
            self.user_data.join("secrets"),
        ];
        for dir in dirs {
            fs::create_dir_all(&dir)?;
        }
        Ok(())
    }

    /// 切换缓存目录（用户可在设置中指定），失败时回落到默认目录。
    pub fn configure_cache_dir(&mut self, dir: &str) -> bool {
        let target = if dir.trim().is_empty() {
            self.user_data.join("cache")
        } else {
            PathBuf::from(dir.trim())
        };
        if fs::create_dir_all(&target).is_err() {
            return false;
        }
        self.cache_dir = target;
        true
    }
}
