//! 应用设置的读写、合并与迁移。
//!
//! 设置以 JSON 值保存，字段与 `src/shared/types.ts` 的 `AppSettings` 一致。
//! 未知字段在合并前被收敛，避免旧版本残留污染；敏感凭据不落在这里。

use crate::error::{AppError, AppResult};
use crate::paths::AppPaths;
use crate::utils::{atomic_write_file, now_millis};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

/// 首次启动、重置时使用的默认设置。
pub fn default_settings() -> Value {
    json!({
        "schemaVersion": 2,
        "appearance": { "themeMode": "light" },
        "fileIcon": { "id": "page-markdown" },
        "typography": {
            "fontFamily": "sans",
            "fontSize": 14,
            "lineHeight": 2.05,
            "maxWidth": 740,
            "docThemeId": "default"
        },
        "editor": {
            "autosave": true,
            "autosaveDelayMs": 1200,
            "typewriter": false,
            "showLineNumbers": true,
            "loadRemoteImages": false,
            "spellcheck": false
        },
        "agent": { "approvalMode": "ask", "maxRounds": 12, "temperature": 0.3 },
        "web": {
            "enabled": true,
            "provider": "tavily",
            "endpoint": "",
            "maxResults": 5,
            "allowFetch": true,
            "allowBrowser": true,
            "maxCallsPerTask": 8
        },
        "prediction": {
            "enabled": true,
            "auto": true,
            "debounceMs": 800,
            "maxPerMinute": 6,
            "maxTokens": 120
        },
        "export": {
            "includeTheme": true,
            "includeSources": true,
            "pageSize": "A4",
            "marginMm": 18
        },
        "storage": { "assetsFolder": "assets", "cacheDir": "", "demoWorkspaceDir": "" },
        "appBehavior": { "closeAction": "ask", "restoreSession": true, "autoUpdate": true },
        "openFiles": [],
        "recentFiles": [],
        "recentWorkspaces": [],
        "workspaceRoots": [],
        "activeWorkspaceRoot": ""
    })
}

/// 负责设置的加载、合并与持久化。
pub struct SettingsStore {
    paths: AppPaths,
    value: Value,
    loaded: bool,
}

impl SettingsStore {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            value: default_settings(),
            loaded: false,
        }
    }

    /// 从磁盘读取配置并与默认值合并。
    pub fn load(&mut self) -> Value {
        if self.loaded {
            return self.value.clone();
        }
        let loaded = fs::read_to_string(&self.paths.settings_file)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .map(|parsed| normalize_settings(parsed))
            .unwrap_or_else(default_settings);
        self.value = loaded;
        self.loaded = true;
        self.value.clone()
    }

    pub fn get(&self) -> Value {
        self.value.clone()
    }

    /// 合并局部设置并写盘。
    pub fn update(&mut self, patch: &Value) -> AppResult<Value> {
        let mut next = self.value.clone();
        let Some(target) = next.as_object_mut() else {
            return Err(AppError::invalid_input("设置格式损坏。"));
        };
        if let Some(patch_obj) = patch.as_object() {
            for (key, value) in patch_obj {
                if key == "schemaVersion" {
                    continue;
                }
                if let Some(existing) = target.get_mut(key) {
                    if existing.is_object() && value.is_object() {
                        merge_object(existing, value);
                    } else if matches!(
                        key.as_str(),
                        "openFiles"
                            | "recentFiles"
                            | "recentWorkspaces"
                            | "workspaceRoots"
                            | "activeWorkspaceRoot"
                    ) {
                        // 这些字段由主进程维护，界面提交的局部更新不直接覆盖
                    } else {
                        *existing = value.clone();
                    }
                }
            }
        }
        let normalized = normalize_settings(next);
        self.value = normalized.clone();
        self.persist()?;
        Ok(normalized)
    }

    /// 恢复默认设置，保留最近记录。
    pub fn reset(&mut self) -> AppResult<Value> {
        let mut next = default_settings();
        if let Some(previous) = self.value.as_object() {
            for key in ["recentFiles", "recentWorkspaces"] {
                if let Some(value) = previous.get(key) {
                    next[key] = value.clone();
                }
            }
        }
        self.value = next.clone();
        self.persist()?;
        Ok(next)
    }

    pub fn persist(&self) -> AppResult<()> {
        let raw = serde_json::to_vec_pretty(&self.value).map_err(|error| {
            AppError::save_failed("序列化设置失败。").with_details(error.to_string())
        })?;
        atomic_write_file(&self.paths.settings_file, &raw)
    }

    /// 记录最近打开的文稿，限制为 12 条。
    pub fn remember_file(&mut self, path: &str, title: &str) {
        let entry = json!({ "path": path, "title": title, "openedAt": now_millis() });
        let mut list = self
            .value
            .get("recentFiles")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        list.retain(|item| item.get("path").and_then(Value::as_str) != Some(path));
        list.insert(0, entry);
        list.truncate(12);
        self.value["recentFiles"] = Value::Array(list);
        let _ = self.persist();
    }

    /// 记录最近使用的工作目录。
    pub fn remember_workspace(&mut self, path: &str) {
        let mut list = self
            .value
            .get("recentWorkspaces")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let existing = list
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect::<Vec<_>>();
        list = existing
            .into_iter()
            .filter(|item| !same_path_text(item, path))
            .map(Value::String)
            .collect();
        list.insert(0, Value::String(path.to_string()));
        list.truncate(12);
        self.value["recentWorkspaces"] = Value::Array(list);
        let _ = self.persist();
    }

    /// 写入当前打开的文稿路径列表，供下次启动恢复。
    pub fn set_open_files(&mut self, paths: Vec<String>) {
        self.value["openFiles"] = json!(paths);
        let _ = self.persist();
    }

    /// 写入已显示的工作目录列表与活动目录。
    pub fn set_workspace_roots(&mut self, roots: Vec<String>, active: &str) {
        self.value["workspaceRoots"] = json!(roots);
        self.value["activeWorkspaceRoot"] = json!(active);
        let _ = self.persist();
    }

    /// 示例工作区迁移后同步最近记录与打开记录中的路径。
    #[allow(dead_code)] // 示例文件区迁移命令接入后启用
    pub fn relocate_workspace_path(&mut self, from: &Path, to: &Path) {
        let from_text = from.to_string_lossy().to_string();
        let to_text = to.to_string_lossy().to_string();
        let replace = |value: &mut Value| {
            if let Some(array) = value.as_array_mut() {
                for item in array.iter_mut() {
                    if let Some(text) = item.as_str() {
                        if text == from_text {
                            *item = Value::String(to_text.clone());
                        } else if let Some(rest) = text.strip_prefix(&format!("{from_text}/")) {
                            *item = Value::String(format!("{to_text}/{rest}"));
                        } else if let Some(rest) = text.strip_prefix(&format!("{from_text}\\")) {
                            *item = Value::String(format!("{to_text}/{rest}"));
                        }
                    }
                }
            }
        };
        for key in [
            "openFiles",
            "recentWorkspaces",
            "workspaceRoots",
            "recentFiles",
        ] {
            if let Some(value) = self.value.get_mut(key) {
                replace(value);
            }
        }
        if self
            .value
            .get("activeWorkspaceRoot")
            .and_then(Value::as_str)
            == Some(from_text.as_str())
        {
            self.value["activeWorkspaceRoot"] = Value::String(to_text);
        }
        let _ = self.persist();
    }

    pub fn open_files(&self) -> Vec<String> {
        string_array(&self.value, "openFiles")
    }

    pub fn workspace_roots(&self) -> Vec<String> {
        string_array(&self.value, "workspaceRoots")
    }

    pub fn active_workspace_root(&self) -> String {
        self.value
            .get("activeWorkspaceRoot")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    pub fn recent_files(&self) -> Vec<Value> {
        self.value
            .get("recentFiles")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    pub fn demo_workspace_dir(&self) -> String {
        self.value
            .pointer("/storage/demoWorkspaceDir")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }
}

fn same_path_text(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

fn string_array(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// 递归合并对象字段。
fn merge_object(target: &mut Value, patch: &Value) {
    let (Some(target_obj), Some(patch_obj)) = (target.as_object_mut(), patch.as_object()) else {
        return;
    };
    for (key, value) in patch_obj {
        if let Some(existing) = target_obj.get_mut(key) {
            if existing.is_object() && value.is_object() {
                merge_object(existing, value);
            } else {
                *existing = value.clone();
            }
        }
    }
}

/// 以默认值为骨架收敛未知字段，并对数值做范围限制。
fn normalize_settings(parsed: Value) -> Value {
    let mut merged = default_settings();
    merge_object(&mut merged, &parsed);
    clamp_number(&mut merged, "/typography/fontSize", 10.0, 32.0, 14.0);
    clamp_number(&mut merged, "/typography/lineHeight", 1.2, 3.2, 2.05);
    clamp_number(&mut merged, "/typography/maxWidth", 480.0, 1200.0, 740.0);
    clamp_number(
        &mut merged,
        "/editor/autosaveDelayMs",
        300.0,
        10_000.0,
        1200.0,
    );
    clamp_number(&mut merged, "/agent/maxRounds", 1.0, 24.0, 12.0);
    clamp_number(&mut merged, "/agent/temperature", 0.0, 2.0, 0.3);
    sanitize_assets_folder(&mut merged);
    if !matches!(
        merged
            .get("appearance")
            .and_then(|v| v.get("themeMode"))
            .and_then(Value::as_str),
        Some("light" | "dark" | "system")
    ) {
        merged["appearance"]["themeMode"] = json!("light");
    }
    if !matches!(
        merged
            .get("typography")
            .and_then(|v| v.get("docThemeId"))
            .and_then(Value::as_str),
        Some("default" | "serif" | "minimal")
    ) {
        merged["typography"]["docThemeId"] = json!("default");
    }
    merged
}

fn clamp_number(value: &mut Value, pointer: &str, min: f64, max: f64, fallback: f64) {
    let current = value.pointer(pointer).and_then(Value::as_f64);
    let next = current
        .filter(|number| number.is_finite())
        .map(|number| number.min(max).max(min))
        .unwrap_or(fallback);
    let mut cursor = value;
    let parts = pointer
        .trim_start_matches('/')
        .split('/')
        .collect::<Vec<_>>();
    for part in &parts[..parts.len() - 1] {
        if let Some(next_cursor) = cursor.get_mut(*part) {
            cursor = next_cursor;
        } else {
            return;
        }
    }
    if let Some(slot) = cursor.get_mut(parts[parts.len() - 1]) {
        // 整数值保持整数类型，避免设置文件里出现 18.0 这类浮点噪声
        *slot = if next.fract() == 0.0 {
            json!(next as i64)
        } else {
            json!(next)
        };
    }
}

/// 资源目录只允许文稿内的相对目录名，拒绝绝对路径与 `..`。
fn sanitize_assets_folder(settings: &mut Value) {
    let raw = settings
        .pointer("/storage/assetsFolder")
        .and_then(Value::as_str)
        .unwrap_or("assets")
        .trim()
        .replace('\\', "/");
    let cleaned = raw.trim_start_matches("./").trim_start_matches('/');
    let segments = cleaned
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    let next = if segments.is_empty()
        || segments
            .iter()
            .any(|segment| *segment == "." || *segment == "..")
    {
        "assets".to_string()
    } else {
        segments.join("/").chars().take(120).collect()
    };
    settings["storage"]["assetsFolder"] = json!(next);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::new_id;

    fn temp_paths() -> AppPaths {
        let dir = std::env::temp_dir().join(format!("moye-settings-{}", new_id("test")));
        std::fs::create_dir_all(&dir).unwrap();
        AppPaths::new(dir, None)
    }

    #[test]
    fn defaults_are_stable_and_patch_merges_nested_objects() {
        let paths = temp_paths();
        let mut store = SettingsStore::new(paths.clone());
        let initial = store.load();
        assert_eq!(initial["schemaVersion"], 2);
        let next = store
            .update(
                &json!({ "typography": { "fontSize": 18 }, "appearance": { "themeMode": "dark" } }),
            )
            .unwrap();
        assert_eq!(next["typography"]["fontSize"], 18);
        assert_eq!(next["typography"]["lineHeight"], 2.05);
        assert_eq!(next["appearance"]["themeMode"], "dark");
        let _ = std::fs::remove_dir_all(paths.user_data);
    }

    #[test]
    fn assets_folder_rejects_escape() {
        let paths = temp_paths();
        let mut store = SettingsStore::new(paths.clone());
        store.load();
        let next = store
            .update(&json!({ "storage": { "assetsFolder": "../evil" } }))
            .unwrap();
        assert_eq!(next["storage"]["assetsFolder"], "assets");
        let _ = std::fs::remove_dir_all(paths.user_data);
    }
}
