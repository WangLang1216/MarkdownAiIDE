//! 写作风格配置服务：用户显式保存的语气、受众、术语与结构偏好。

use crate::error::{AppError, AppResult};
use crate::paths::AppPaths;
use crate::utils::{atomic_write_file, new_id, now_millis};
use serde_json::{json, Value};
use std::fs;

/// 维护风格配置的增删改查。
pub struct StyleService {
    paths: AppPaths,
    profiles: Vec<Value>,
    loaded: bool,
}

impl StyleService {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            profiles: Vec::new(),
            loaded: false,
        }
    }

    pub fn load(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        self.profiles = fs::read_to_string(&self.paths.styles_file)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|value| value.get("profiles").cloned())
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default();
    }

    pub fn list(&self) -> Value {
        let mut list = self.profiles.clone();
        list.sort_by(|a, b| {
            let left = a.get("updatedAt").and_then(Value::as_u64).unwrap_or(0);
            let right = b.get("updatedAt").and_then(Value::as_u64).unwrap_or(0);
            right.cmp(&left)
        });
        Value::Array(list)
    }

    pub fn save(&mut self, input: &Value) -> AppResult<Value> {
        let name = input
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if name.is_empty() {
            return Err(AppError::invalid_input("风格名称不能为空。"));
        }
        let requested_id = input.get("profileId").and_then(Value::as_str);
        let existing = requested_id.and_then(|id| {
            self.profiles
                .iter()
                .find(|item| item.get("profileId").and_then(Value::as_str) == Some(id))
                .cloned()
        });
        let profile_id = existing
            .as_ref()
            .and_then(|item| item.get("profileId").and_then(Value::as_str))
            .map(str::to_string)
            .or_else(|| requested_id.map(str::to_string))
            .unwrap_or_else(|| new_id("style"));
        let version = existing
            .as_ref()
            .and_then(|item| item.get("version").and_then(Value::as_u64))
            .unwrap_or(0)
            + 1;
        let cleaned = |key: &str| {
            input
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| Value::String(value.to_string()))
                .unwrap_or(Value::Null)
        };
        let profile = json!({
            "profileId": profile_id,
            "version": version,
            "scope": input.get("scope").cloned().unwrap_or(json!("document")),
            "name": name,
            "tone": cleaned("tone"),
            "audience": cleaned("audience"),
            "language": cleaned("language"),
            "terminology": input.get("terminology").cloned().filter(Value::is_object).unwrap_or_else(|| json!({})),
            "sampleSourceIds": input.get("sampleSourceIds").cloned().filter(Value::is_array).unwrap_or_else(|| json!([])),
            "preferredStructures": input.get("preferredStructures").cloned().filter(Value::is_array).unwrap_or_else(|| json!([])),
            "updatedAt": now_millis()
        });
        if existing.is_some() {
            for item in &mut self.profiles {
                if item.get("profileId") == profile.get("profileId") {
                    *item = profile.clone();
                }
            }
        } else {
            self.profiles.push(profile.clone());
        }
        self.persist()?;
        Ok(profile)
    }

    pub fn remove(&mut self, profile_id: &str) -> AppResult<()> {
        self.profiles
            .retain(|item| item.get("profileId").and_then(Value::as_str) != Some(profile_id));
        self.persist()
    }

    fn persist(&self) -> AppResult<()> {
        let raw =
            serde_json::to_vec_pretty(&json!({ "profiles": self.profiles })).map_err(|error| {
                AppError::save_failed("序列化风格配置失败。").with_details(error.to_string())
            })?;
        atomic_write_file(&self.paths.styles_file, &raw)
    }
}
