//! 文稿主题服务：只提供随应用内置的三款排版主题。

use crate::error::{AppError, AppResult};
use crate::settings::SettingsStore;
use serde_json::{json, Value};

pub fn builtin_themes() -> Value {
    json!([
        {
            "themeId": "default",
            "name": "小彭友 · 默认",
            "builtinFont": "sans"
        },
        {
            "themeId": "serif",
            "name": "纸感 · 衬线",
            "builtinFont": "serif"
        },
        {
            "themeId": "minimal",
            "name": "极简 · 留白",
            "builtinFont": "sans"
        }
    ])
}

/// 管理内置文稿主题列表与激活。
pub struct ThemeService;

impl ThemeService {
    pub fn new() -> Self {
        Self
    }

    pub fn list(&self) -> Value {
        builtin_themes()
    }

    pub fn activate(&self, theme_id: &str, settings: &mut SettingsStore) -> AppResult<Value> {
        let exists = builtin_themes()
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
}
