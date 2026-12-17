//! 模型 Provider 配置服务：持久化非敏感字段，密钥交给 [`SecretService`]。
//!
//! 兼容 OpenAI Chat Completions 协议；支持内置离线演示（mock）用于无网络体验。

use crate::error::{AppError, AppResult};
use crate::paths::AppPaths;
use crate::secrets::SecretService;
use crate::utils::{atomic_write_file, new_id, now_millis};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::time::{Duration, Instant};

/// 模型能力声明。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilities {
    pub text: bool,
    pub vision: bool,
    pub tool_calling: bool,
    pub structured_output: bool,
    pub streaming: bool,
}

impl ModelCapabilities {
    fn infer(kind: &str, model: &str, override_caps: Option<&Value>) -> Self {
        let vision_hint = regex_like_vision(model);
        let mut caps = if kind == "mock" {
            Self {
                text: true,
                vision: true,
                tool_calling: true,
                structured_output: true,
                streaming: true,
            }
        } else {
            Self {
                text: true,
                vision: vision_hint,
                tool_calling: true,
                structured_output: kind == "openai",
                streaming: true,
            }
        };
        if let Some(overrides) = override_caps.and_then(Value::as_object) {
            for (key, value) in overrides {
                if let Some(flag) = value.as_bool() {
                    match key.as_str() {
                        "text" => caps.text = flag,
                        "vision" => caps.vision = flag,
                        "toolCalling" => caps.tool_calling = flag,
                        "structuredOutput" => caps.structured_output = flag,
                        "streaming" => caps.streaming = flag,
                        _ => {}
                    }
                }
            }
        }
        caps
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderConfig {
    pub provider_id: String,
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub model: String,
    pub capabilities: ModelCapabilities,
    #[serde(default)]
    pub has_secret: bool,
    pub is_default: bool,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub message: String,
    pub capabilities: ModelCapabilities,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<String>>,
}

/// 维护模型配置、默认选择与连接测试。
pub struct ProviderService {
    paths: AppPaths,
    configs: Vec<ProviderConfig>,
    loaded: bool,
}

impl ProviderService {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            configs: Vec::new(),
            loaded: false,
        }
    }

    pub fn load(&mut self, secrets: &SecretService) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let mut configs = fs::read_to_string(&self.paths.providers_file)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|value| value.get("providers").cloned())
            .and_then(|value| serde_json::from_value::<Vec<ProviderConfig>>(value).ok())
            .unwrap_or_default();
        if configs.is_empty() {
            let now = now_millis();
            configs.push(ProviderConfig {
                provider_id: "provider_mock".to_string(),
                name: "内置演示".to_string(),
                kind: "mock".to_string(),
                base_url: "mock://local".to_string(),
                model: "mock-writer".to_string(),
                capabilities: ModelCapabilities::infer("mock", "mock-writer", None),
                has_secret: false,
                is_default: true,
                created_at: now,
                updated_at: now,
                temperature: None,
                max_output_tokens: None,
            });
            self.configs = configs;
            let _ = self.persist();
        } else {
            self.configs = configs;
        }
        for config in &mut self.configs {
            config.has_secret = secrets.has(&config.provider_id);
        }
    }

    pub fn list(&self, secrets: &SecretService) -> Vec<ProviderConfig> {
        self.configs
            .iter()
            .cloned()
            .map(|mut config| {
                config.has_secret = secrets.has(&config.provider_id);
                config
            })
            .collect()
    }

    pub fn get(&self, provider_id: &str) -> AppResult<ProviderConfig> {
        self.configs
            .iter()
            .find(|item| item.provider_id == provider_id)
            .cloned()
            .ok_or_else(|| AppError::new("PROVIDER_NOT_CONFIGURED", "模型配置不存在。"))
    }

    pub fn get_default(&self) -> AppResult<ProviderConfig> {
        self.configs
            .iter()
            .find(|item| item.is_default)
            .or_else(|| self.configs.first())
            .cloned()
            .ok_or_else(|| AppError::new("PROVIDER_NOT_CONFIGURED", "尚未配置可用的模型服务。"))
    }

    /// 保存配置；apiKey 为空串表示清除已有密钥。
    pub fn save(&mut self, input: &Value, secrets: &SecretService) -> AppResult<ProviderConfig> {
        let name = input
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if name.is_empty() {
            return Err(AppError::invalid_input("配置名称不能为空。"));
        }
        let model = input
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if model.is_empty() {
            return Err(AppError::invalid_input("模型名称不能为空。"));
        }
        let kind = input
            .get("kind")
            .and_then(Value::as_str)
            .filter(|value| matches!(*value, "openai" | "ollama" | "custom" | "mock"))
            .unwrap_or("custom");
        let raw_base = input
            .get("baseUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let base_url = if kind == "mock" {
            "mock://local".to_string()
        } else {
            normalize_base_url(raw_base)?
        };
        let existing = input
            .get("providerId")
            .and_then(Value::as_str)
            .and_then(|id| {
                self.configs
                    .iter()
                    .find(|item| item.provider_id == id)
                    .cloned()
            });
        let provider_id = existing
            .as_ref()
            .map(|item| item.provider_id.clone())
            .or_else(|| {
                input
                    .get("providerId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| new_id("provider"));
        if let Some(api_key) = input.get("apiKey").and_then(Value::as_str) {
            if api_key.trim().is_empty() {
                let _ = secrets.delete(&provider_id);
            } else {
                secrets.set(&provider_id, api_key.trim())?;
            }
        }
        let now = now_millis();
        let capability_patch = input.get("capabilities").cloned().or_else(|| {
            existing
                .as_ref()
                .and_then(|item| serde_json::to_value(&item.capabilities).ok())
        });
        let config = ProviderConfig {
            provider_id: provider_id.clone(),
            name: name.to_string(),
            kind: kind.to_string(),
            base_url,
            model: model.to_string(),
            capabilities: ModelCapabilities::infer(kind, model, capability_patch.as_ref()),
            has_secret: secrets.has(&provider_id),
            is_default: existing
                .as_ref()
                .map(|item| item.is_default)
                .unwrap_or(self.configs.is_empty()),
            created_at: existing.as_ref().map(|item| item.created_at).unwrap_or(now),
            updated_at: now,
            temperature: input
                .get("temperature")
                .and_then(Value::as_f64)
                .or_else(|| existing.as_ref().and_then(|item| item.temperature)),
            max_output_tokens: input
                .get("maxOutputTokens")
                .and_then(Value::as_u64)
                .map(|value| value as u32)
                .or_else(|| existing.as_ref().and_then(|item| item.max_output_tokens)),
        };
        if let Some(index) = self
            .configs
            .iter()
            .position(|item| item.provider_id == provider_id)
        {
            self.configs[index] = config.clone();
        } else {
            self.configs.push(config.clone());
        }
        self.persist()?;
        Ok(config)
    }

    pub fn remove(&mut self, provider_id: &str, secrets: &SecretService) -> AppResult<()> {
        let Some(target) = self
            .configs
            .iter()
            .find(|item| item.provider_id == provider_id)
            .cloned()
        else {
            return Ok(());
        };
        self.configs.retain(|item| item.provider_id != provider_id);
        let _ = secrets.delete(provider_id);
        if target.is_default {
            if let Some(first) = self.configs.first_mut() {
                first.is_default = true;
            }
        }
        self.persist()
    }

    pub fn set_default(
        &mut self,
        provider_id: &str,
        secrets: &SecretService,
    ) -> AppResult<Vec<ProviderConfig>> {
        self.get(provider_id)?;
        for config in &mut self.configs {
            config.is_default = config.provider_id == provider_id;
        }
        self.persist()?;
        Ok(self.list(secrets))
    }

    fn persist(&self) -> AppResult<()> {
        let payload = json!({ "providers": self.configs });
        let raw = serde_json::to_vec_pretty(&payload).map_err(|error| {
            AppError::save_failed("序列化模型配置失败。").with_details(error.to_string())
        })?;
        atomic_write_file(&self.paths.providers_file, &raw)
    }
}

/// 测试单个 Provider 配置的连接并返回耗时与能力信息。
pub async fn test_config(
    config: &ProviderConfig,
    secrets: &SecretService,
) -> AppResult<ConnectionResult> {
    let started = Instant::now();
    if config.kind == "mock" {
        return Ok(ConnectionResult {
            ok: true,
            latency_ms: started.elapsed().as_millis() as u64,
            message: "内置演示可用，无需网络。".to_string(),
            capabilities: config.capabilities.clone(),
            models: Some(vec![config.model.clone()]),
        });
    }
    let probe = chat_completion(config, secrets, "ping", 8).await;
    let latency_ms = started.elapsed().as_millis() as u64;
    match probe {
        Ok(_) => Ok(ConnectionResult {
            ok: true,
            latency_ms,
            message: "连接成功。".to_string(),
            capabilities: config.capabilities.clone(),
            models: Some(vec![config.model.clone()]),
        }),
        Err(error) => Ok(ConnectionResult {
            ok: false,
            latency_ms,
            message: error.message,
            capabilities: config.capabilities.clone(),
            models: None,
        }),
    }
}

/// 规范化服务根地址：去掉尾部 `/` 与重复的 `/chat/completions`。
pub fn normalize_base_url(raw: &str) -> AppResult<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(AppError::invalid_input("请填写模型服务地址。"));
    }
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err(AppError::invalid_input(
            "模型服务地址需要以 http:// 或 https:// 开头。",
        ));
    }
    let trimmed = trimmed
        .trim_end_matches("/chat/completions")
        .trim_end_matches('/');
    Ok(trimmed.to_string())
}

fn regex_like_vision(model: &str) -> bool {
    let lower = model.to_lowercase();
    [
        "gpt-4o", "gpt-4.1", "gpt-5", "o3", "o4", "vision", "claude", "gemini", "qwen", "vl",
        "llava", "pixtral", "glm-4v",
    ]
    .iter()
    .any(|hint| lower.contains(hint))
}

/// 发起一次非流式 Chat Completions 请求，返回助手文本。
/// 目前用于连接测试与后续 Agent 的基础对话调用。
pub async fn chat_completion(
    config: &ProviderConfig,
    secrets: &SecretService,
    prompt: &str,
    max_tokens: u32,
) -> AppResult<String> {
    if config.kind == "mock" {
        return Ok(format!(
            "（演示回复）已收到：{}",
            prompt.chars().take(80).collect::<String>()
        ));
    }
    let api_key = secrets
        .get(&config.provider_id)
        .ok_or_else(|| AppError::new("PROVIDER_AUTH", "模型服务尚未配置密钥。"))?;
    let endpoint = format!(
        "{}/v1/chat/completions",
        config.base_url.trim_end_matches('/')
    );
    let endpoint = if config.base_url.ends_with("/v1") {
        format!("{}/chat/completions", config.base_url.trim_end_matches('/'))
    } else {
        endpoint
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|error| {
            AppError::new("PROVIDER_ERROR", "创建 HTTP 客户端失败。")
                .with_details(error.to_string())
        })?;
    let body = json!({
        "model": config.model,
        "messages": [{ "role": "user", "content": prompt }],
        "stream": false,
        "max_tokens": max_tokens.min(1024)
    });
    let response = client
        .post(&endpoint)
        .bearer_auth(api_key)
        .json(&body)
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                AppError::new("PROVIDER_TIMEOUT", "模型服务响应超时。")
            } else {
                AppError::new("PROVIDER_ERROR", "无法连接模型服务。")
                    .with_details(error.to_string())
            }
        })?;
    let status = response.status();
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err(AppError::new(
            "PROVIDER_AUTH",
            "模型服务认证失败，请检查密钥。",
        ));
    }
    if status.as_u16() == 429 {
        return Err(AppError::new(
            "PROVIDER_RATE_LIMIT",
            "模型服务限流，请稍后重试。",
        ));
    }
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        return Err(
            AppError::new("PROVIDER_ERROR", "模型服务返回错误。").with_details(format!(
                "HTTP {status}: {}",
                text.chars().take(200).collect::<String>()
            )),
        );
    }
    let value: Value = response.json().await.map_err(|error| {
        AppError::new("PROVIDER_ERROR", "模型响应无法解析。").with_details(error.to_string())
    })?;
    Ok(value
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string())
}
