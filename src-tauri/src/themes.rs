//! 文稿主题服务：内置三款排版主题；导入 Typora CSS 的完整隔离流程在分支中逐步补齐。
//!
//! 当前实现返回内置主题并读取本地已导入主题的元数据与 CSS，未知主题返回明确错误。

use crate::error::{AppError, AppResult};
use crate::paths::AppPaths;
use crate::settings::SettingsStore;
use serde_json::{json, Value};
use std::fs;

pub fn builtin_themes() -> Value {
    json!([
        {
            "themeId": "default",
            "name": "小彭友 · 默认",
            "kind": "builtin",
            "builtinFont": "sans",
            "cssScopeId": null,
            "report": null,
            "createdAt": 0
        },
        {
            "themeId": "serif",
            "name": "纸感 · 衬线",
            "kind": "builtin",
            "builtinFont": "serif",
            "cssScopeId": null,
            "report": null,
            "createdAt": 0
        },
        {
            "themeId": "minimal",
            "name": "极简 · 留白",
            "kind": "builtin",
            "builtinFont": "sans",
            "cssScopeId": null,
            "report": null,
            "createdAt": 0
        }
    ])
}

/// 管理主题列表、激活与 CSS 读取。
pub struct ThemeService {
    paths: AppPaths,
}

impl ThemeService {
    pub fn new(paths: AppPaths) -> Self {
        Self { paths }
    }

    fn imported_themes(&self) -> Vec<Value> {
        let mut list = Vec::new();
        let Ok(entries) = fs::read_dir(&self.paths.themes_dir) else {
            return list;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("theme_") {
                continue;
            }
            let Ok(raw) = fs::read_to_string(entry.path().join("meta.json")) else {
                continue;
            };
            let Ok(mut meta) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            if let Some(object) = meta.as_object_mut() {
                object.remove("sourceName");
                object.remove("previewScope");
            }
            list.push(meta);
        }
        list
    }

    pub fn list(&self) -> Value {
        let mut themes = builtin_themes().as_array().cloned().unwrap_or_default();
        themes.extend(self.imported_themes());
        Value::Array(themes)
    }

    pub fn activate(&self, theme_id: &str, settings: &mut SettingsStore) -> AppResult<Value> {
        let exists = self
            .list()
            .as_array()
            .map(|themes| {
                themes
                    .iter()
                    .any(|theme| theme.get("themeId").and_then(Value::as_str) == Some(theme_id))
            })
            .unwrap_or(false);
        if !exists {
            return Err(AppError::new("THEME_INVALID", "主题不存在。"));
        }
        settings.update(&json!({ "typography": { "docThemeId": theme_id } }))?;
        Ok(self.list())
    }

    pub fn remove(&self, theme_id: &str, settings: &mut SettingsStore) -> AppResult<Value> {
        if theme_id == "default" || theme_id == "serif" || theme_id == "minimal" {
            return Err(AppError::new("THEME_INVALID", "内置主题不能删除。"));
        }
        let dir = self.paths.themes_dir.join(theme_id);
        if dir.exists() {
            fs::remove_dir_all(dir)?;
        }
        settings.update(&json!({ "typography": { "docThemeId": "default" } }))?;
        Ok(self.list())
    }

    pub fn css(&self, theme_id: &str) -> AppResult<String> {
        if theme_id == "default" || theme_id == "serif" || theme_id == "minimal" {
            return Ok(String::new());
        }
        let path = self.paths.themes_dir.join(theme_id).join("compiled.css");
        fs::read_to_string(path).map_err(|_| AppError::new("THEME_INVALID", "主题样式不存在。"))
    }
}
