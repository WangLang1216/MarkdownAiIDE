//! 密钥服务：优先使用系统凭据库（Windows Credential Manager / macOS Keychain / Secret Service），
//! 不可用时回落到仅本机可读的应用数据文件，避免把密钥写进设置或日志。

use crate::error::{AppError, AppResult};
use crate::paths::AppPaths;
use base64::Engine;
use std::collections::HashMap;
use std::fs;
use std::sync::Mutex;

const SERVICE_NAME: &str = "cn.xiaopengyou.markdownide";
/// 旧标识期间写入系统凭据库的服务名：读取时回退并顺手迁移。
const LEGACY_SERVICE_NAME: &str = "cn.moye.markdownide";

/// 管理模型与联网检索凭据。
pub struct SecretService {
    paths: AppPaths,
    cache: Mutex<HashMap<String, String>>,
}

impl SecretService {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn load(&self) {
        if let Ok(raw) = fs::read_to_string(&self.paths.secrets_file) {
            if let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&raw) {
                let mut cache = self.cache.lock().unwrap();
                for (key, value) in map {
                    if let Some(decoded) = decode(&value) {
                        cache.insert(key, decoded);
                    }
                }
            }
        }
    }

    fn keyring_entry(&self, key: &str) -> Option<keyring::Entry> {
        keyring::Entry::new(SERVICE_NAME, key).ok()
    }

    fn legacy_keyring_entry(&self, key: &str) -> Option<keyring::Entry> {
        keyring::Entry::new(LEGACY_SERVICE_NAME, key).ok()
    }

    pub fn set(&self, key: &str, secret: &str) -> AppResult<()> {
        {
            let mut cache = self.cache.lock().unwrap();
            cache.insert(key.to_string(), secret.to_string());
        }
        if let Some(entry) = self.keyring_entry(key) {
            if entry.set_password(secret).is_ok() {
                // 部分后端（例如未启用平台特性时的 mock 存储）写入会返回成功但不会真正持久化，
                // 回读确认后再跳过本地回退文件，避免重启后密钥丢失。
                let persisted = self
                    .keyring_entry(key)
                    .and_then(|check| check.get_password().ok())
                    .map(|stored| stored == secret)
                    .unwrap_or(false);
                if persisted {
                    return Ok(());
                }
            }
        }
        self.persist_fallback()
    }

    pub fn get(&self, key: &str) -> Option<String> {
        if let Some(entry) = self.keyring_entry(key) {
            if let Ok(password) = entry.get_password() {
                return Some(password);
            }
        }
        // 旧标识写入的凭据：读到后迁移到新服务名，迁移成功再删除旧条目
        if let Some(entry) = self.legacy_keyring_entry(key) {
            if let Ok(password) = entry.get_password() {
                if let Some(next) = self.keyring_entry(key) {
                    if next.set_password(&password).is_ok() {
                        let _ = entry.delete_credential();
                    }
                }
                return Some(password);
            }
        }
        self.cache.lock().unwrap().get(key).cloned()
    }

    pub fn has(&self, key: &str) -> bool {
        self.get(key)
            .map(|value| !value.is_empty())
            .unwrap_or(false)
    }

    pub fn delete(&self, key: &str) -> AppResult<()> {
        self.cache.lock().unwrap().remove(key);
        if let Some(entry) = self.keyring_entry(key) {
            let _ = entry.delete_credential();
        }
        if let Some(entry) = self.legacy_keyring_entry(key) {
            let _ = entry.delete_credential();
        }
        self.persist_fallback()
    }

    fn persist_fallback(&self) -> AppResult<()> {
        let cache = self.cache.lock().unwrap();
        let encoded: HashMap<String, String> = cache
            .iter()
            .map(|(key, value)| (key.clone(), encode(value)))
            .collect();
        let raw = serde_json::to_vec_pretty(&encoded).map_err(|error| {
            AppError::save_failed("序列化凭据失败。").with_details(error.to_string())
        })?;
        if let Some(parent) = self.paths.secrets_file.parent() {
            fs::create_dir_all(parent)?;
        }
        crate::utils::atomic_write_file(&self.paths.secrets_file, &raw)
    }
}

fn encode(value: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(value.as_bytes())
}

fn decode(value: &str) -> Option<String> {
    base64::engine::general_purpose::STANDARD
        .decode(value)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
}

/// 联网搜索的密钥引用键。
pub const WEB_SECRET_REF: &str = "web.search";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::new_id;

    #[test]
    fn secret_roundtrip_uses_keyring_or_encoded_fallback() {
        let dir = std::env::temp_dir().join(new_id("moye-secret"));
        fs::create_dir_all(&dir).unwrap();
        let paths = AppPaths::new(dir.clone(), None);
        paths.ensure_directories().unwrap();
        let service = SecretService::new(paths.clone());
        let key = format!("test.{}", new_id("key"));
        service.set(&key, "sk-demo").unwrap();
        assert_eq!(service.get(&key).as_deref(), Some("sk-demo"));
        // 若回落到本地文件，文件里绝不能出现明文
        if let Ok(raw) = fs::read_to_string(&paths.secrets_file) {
            assert!(!raw.contains("sk-demo"));
        }
        service.delete(&key).unwrap();
        assert_eq!(service.get(&key), None);
        assert_eq!(decode(&encode("sk-demo")).as_deref(), Some("sk-demo"));
        let _ = fs::remove_dir_all(&paths.user_data);
    }

    #[test]
    fn secret_survives_service_restart() {
        let dir = std::env::temp_dir().join(new_id("moye-secret-restart"));
        fs::create_dir_all(&dir).unwrap();
        let paths = AppPaths::new(dir.clone(), None);
        paths.ensure_directories().unwrap();
        let key = format!("test.{}", new_id("key"));
        {
            let first = SecretService::new(paths.clone());
            first.set(&key, "sk-restart").unwrap();
        }
        // 模拟退出后重新启动：新的服务实例必须能从持久化后端读回密钥
        let second = SecretService::new(paths.clone());
        second.load();
        assert_eq!(second.get(&key).as_deref(), Some("sk-restart"));
        assert!(second.has(&key));
        second.delete(&key).unwrap();
        let _ = fs::remove_dir_all(&paths.user_data);
    }
}
