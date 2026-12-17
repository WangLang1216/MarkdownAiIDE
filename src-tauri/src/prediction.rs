//! 行内预测：光标续写生成短候选，不写文档、不后台抓取网页。
//!
//! 单在途请求 + 频率上限 + 上下文指纹缓存；过期结果由渲染端丢弃。

use crate::error::{AppError, AppResult};
use crate::markdown::{slice_utf16, utf16_len};
use crate::runtime::Runtime;
use crate::utils::{new_id, now_millis, sha256_hex};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PROMPT_VERSION: &str = "prediction-v2";
const CACHE_TTL_MS: u64 = 3 * 60 * 1000;
const MAX_CACHE: usize = 60;
const PREFIX_LIMIT: usize = 1800;
const SUFFIX_LIMIT: usize = 800;

struct CacheEntry {
    text: String,
    created_at: u64,
    context_key: Value,
}

/// 维护续写缓存、频控与在途请求取消。
pub struct PredictionService {
    cache: HashMap<String, CacheEntry>,
    calls: Vec<u64>,
    in_flight: Option<(String, Arc<AtomicBool>)>,
}

impl Default for PredictionService {
    fn default() -> Self {
        Self::new()
    }
}

impl PredictionService {
    pub fn new() -> Self {
        Self {
            cache: HashMap::new(),
            calls: Vec::new(),
            in_flight: None,
        }
    }

    /// 中止与请求 ID 匹配的在途预测。
    pub fn cancel(&mut self, request_id: &str) {
        if let Some((active, flag)) = &self.in_flight {
            if active == request_id {
                flag.store(true, Ordering::SeqCst);
                self.in_flight = None;
            }
        }
    }

    fn enforce_rate(&mut self, trigger: &str, max_per_minute: usize) -> AppResult<()> {
        let now = now_millis();
        self.calls.retain(|time| now.saturating_sub(*time) < 60_000);
        if self.calls.len() >= max_per_minute {
            return Err(if trigger == "auto" {
                AppError::new(
                    "PREDICTION_DISABLED",
                    "自动预测已暂停：达到每分钟调用上限。",
                )
            } else {
                let mut error =
                    AppError::new("PREDICTION_RATE_LIMIT", "预测请求过于频繁，请稍后再试。");
                error.retryable = true;
                error
            });
        }
        self.calls.push(now);
        Ok(())
    }
}

/// 处理一次续写请求；关闭或自动触发条件不满足时返回 `null`。
pub async fn request(
    runtime: &Runtime,
    service: &Arc<Mutex<PredictionService>>,
    input: &Value,
) -> AppResult<Value> {
    let document_id = input
        .get("documentId")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| AppError::invalid_input("缺少 documentId。"))?
        .to_string();
    let revision = input
        .get("revision")
        .and_then(Value::as_u64)
        .ok_or_else(|| AppError::invalid_input("缺少 revision。"))?;
    let offset = input.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let trigger = input
        .get("trigger")
        .and_then(Value::as_str)
        .filter(|value| matches!(*value, "manual" | "auto"))
        .ok_or_else(|| AppError::invalid_input("trigger 必须为 manual 或 auto。"))?
        .to_string();
    let settings = runtime.settings_value();
    let enabled = settings
        .pointer("/prediction/enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if !enabled {
        return Err(AppError::new("PREDICTION_DISABLED", "预测功能已关闭。"));
    }
    let auto_enabled = settings
        .pointer("/prediction/auto")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if trigger == "auto" && !auto_enabled {
        return Ok(Value::Null);
    }
    let snapshot = runtime.snapshot(&document_id)?;
    if snapshot.revision != revision {
        return Err(AppError::new(
            "PREDICTION_STALE",
            "文档已变化，预测请求已过期。",
        ));
    }
    let max_per_minute = settings
        .pointer("/prediction/maxPerMinute")
        .and_then(Value::as_u64)
        .unwrap_or(6) as usize;
    {
        let mut guard = service.lock().unwrap();
        guard.enforce_rate(&trigger, max_per_minute)?;
        if let Some((_, flag)) = guard.in_flight.take() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    let provider = {
        let providers = runtime.providers.lock().unwrap();
        match input.get("providerId").and_then(Value::as_str) {
            Some(id) if !id.is_empty() => providers.get(id)?,
            _ => providers.get_default()?,
        }
    };
    // 离线演示模型不产生可插入的续写内容，避免污染正文
    if provider.kind == "mock" {
        return Ok(Value::Null);
    }

    let total = utf16_len(&snapshot.text);
    let offset = offset.min(total);
    let prefix = slice_utf16(&snapshot.text, offset.saturating_sub(PREFIX_LIMIT), offset);
    let suffix = slice_utf16(&snapshot.text, offset, (offset + SUFFIX_LIMIT).min(total));
    let source_ids: Vec<String> = input
        .get("sourceIds")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let source_ids: Vec<String> = {
        let references = runtime.references.lock().unwrap();
        let assets = references.list();
        let assets = assets.as_array().cloned().unwrap_or_default();
        source_ids
            .into_iter()
            .filter(|id| {
                assets
                    .iter()
                    .any(|asset| asset.get("sourceId").and_then(Value::as_str) == Some(id.as_str()))
            })
            .collect()
    };
    let style_profile_id = input.get("styleProfileId").and_then(Value::as_str);
    let source_digest = runtime.references.lock().unwrap().digest(&source_ids);
    let style_digest = runtime.styles.lock().unwrap().digest(style_profile_id);
    let context_key = json!({
        "documentId": snapshot.document_id,
        "revision": snapshot.revision,
        "fromUtf16": offset,
        "toUtf16": offset,
        "sourceSetDigest": source_digest,
        "styleDigest": style_digest,
        "providerConfigVersion": provider.updated_at
    });
    let cache_key = sha256_hex(
        json!({
            "contextKey": context_key,
            "prefix": prefix,
            "suffix": suffix,
            "provider": provider.provider_id,
            "prompt": PROMPT_VERSION
        })
        .to_string()
        .as_bytes(),
    );
    {
        let guard = service.lock().unwrap();
        if let Some(entry) = guard.cache.get(&cache_key) {
            if now_millis().saturating_sub(entry.created_at) < CACHE_TTL_MS {
                return Ok(json!({
                    "requestId": new_id("pred"),
                    "text": entry.text,
                    "contextKey": entry.context_key,
                    "createdAt": now_millis(),
                    "cached": true,
                    "evidence": []
                }));
            }
        }
    }

    let bundle = runtime.references.lock().unwrap().build_context(
        &source_ids,
        &slice_utf16(
            &prefix,
            utf16_len(&prefix).saturating_sub(400),
            utf16_len(&prefix),
        ),
        6000,
    );
    let style = runtime.styles.lock().unwrap().describe(style_profile_id);
    let included_sources = bundle
        .get("includedSources")
        .and_then(Value::as_array)
        .map(|list| !list.is_empty())
        .unwrap_or(false);
    let mut system = String::from(
        "你是 Markdown 写作的续写引擎。\n只输出紧接光标处应出现的 1–3 句文本，不要解释、不要加代码围栏、不要重复已有内容。\n前文较短（只有一句或一行诗）时也直接从光标处续写，不要返回空内容。\n保持与上下文相同的语言、人称与语气。\n不得编造具体数字、日期、人名或来源；信息不足时写通用表达。",
    );
    if let Some(style) = style.filter(|value| !value.trim().is_empty()) {
        system.push_str("\n\n");
        system.push_str(&style);
    }
    if included_sources {
        let text = bundle.get("text").and_then(Value::as_str).unwrap_or("");
        system.push_str(&format!(
            "\n\n可用参考（仅在确有依据时使用，正文中用 [S1] 等标记）：\n{text}"
        ));
    }
    let mut user = format!(
        "文档：《{}》\n已有前文：\n>>>\n{}\n>>>\n光标在此处。",
        snapshot.title,
        if prefix.is_empty() {
            "（文档开头）"
        } else {
            prefix.as_str()
        }
    );
    if !suffix.is_empty() {
        user.push_str(&format!("\n已有后文（不要重复）：\n>>>\n{suffix}\n>>>"));
    }
    let messages = vec![
        json!({ "role": "system", "content": system }),
        json!({ "role": "user", "content": user }),
    ];
    let cancelled = Arc::new(AtomicBool::new(false));
    let request_id = new_id("pred");
    {
        let mut guard = service.lock().unwrap();
        guard.in_flight = Some((request_id.clone(), Arc::clone(&cancelled)));
    }
    let temperature = settings
        .pointer("/agent/temperature")
        .and_then(Value::as_f64)
        .unwrap_or(0.3)
        .min(0.7);
    let max_tokens = settings
        .pointer("/prediction/maxTokens")
        .and_then(Value::as_u64)
        .unwrap_or(120) as u32;
    let mut on_delta = |_text: &str| {};
    let result = crate::providers::chat_stream(
        &provider,
        &runtime.secrets,
        &messages,
        &[],
        max_tokens,
        temperature,
        &cancelled,
        &mut on_delta,
    )
    .await;
    {
        let mut guard = service.lock().unwrap();
        if let Some((active, _)) = &guard.in_flight {
            if active == &request_id {
                guard.in_flight = None;
            }
        }
    }
    let turn = match result {
        Ok(turn) => turn,
        Err(error) => {
            if cancelled.load(Ordering::SeqCst) || error.code == "CANCELLED" {
                return Ok(Value::Null);
            }
            return Err(error);
        }
    };
    let sanitized = sanitize_completion(&turn.text, &suffix);
    if sanitized.is_empty() {
        return Ok(Value::Null);
    }
    let created_at = now_millis();
    {
        let mut guard = service.lock().unwrap();
        guard.cache.insert(
            cache_key,
            CacheEntry {
                text: sanitized.clone(),
                created_at,
                context_key: context_key.clone(),
            },
        );
        if guard.cache.len() > MAX_CACHE {
            if let Some(oldest_key) = guard
                .cache
                .iter()
                .min_by_key(|(_, entry)| entry.created_at)
                .map(|(key, _)| key.clone())
            {
                guard.cache.remove(&oldest_key);
            }
        }
    }
    tokio::time::sleep(Duration::from_millis(0)).await;
    Ok(json!({
        "requestId": request_id,
        "text": sanitized,
        "contextKey": context_key,
        "createdAt": created_at,
        "cached": false,
        "evidence": []
    }))
}

/// 清理模型输出：去围栏、去解释前缀、避免与后文重复。
pub fn sanitize_completion(raw: &str, suffix: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut text = normalized.trim().to_string();
    if let Some(rest) = text.strip_prefix("```") {
        // 去掉开头围栏及可能存在的语言标记
        let after_line = rest.split_once('\n').map(|(_, body)| body).unwrap_or("");
        text = after_line.trim_end_matches("```").trim().to_string();
    } else {
        text = text.trim_end_matches("```").trim().to_string();
    }
    for prefix in ["续写:", "续写：", "输出:", "输出：", "补全:", "补全："] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest.trim_start().to_string();
            break;
        }
    }
    let quote_pairs = [('"', '"'), ('\'', '\''), ('“', '”')];
    for (open, close) in quote_pairs {
        if text.starts_with(open) && text.ends_with(close) && utf16_len(&text) >= 2 {
            let len = utf16_len(&text);
            text = slice_utf16(&text, 1, len - 1).trim().to_string();
            break;
        }
    }
    if text.is_empty() {
        return String::new();
    }
    let normalized_suffix = slice_utf16(suffix, 0, 60);
    if !normalized_suffix.is_empty() && text.ends_with(&normalized_suffix) {
        let len = utf16_len(&text);
        let keep = len.saturating_sub(utf16_len(&normalized_suffix));
        text = slice_utf16(&text, 0, keep).trim().to_string();
    }
    slice_utf16(&text, 0, 600)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_removes_fences_and_suffix_echo() {
        let raw = "```md\n续写：新的句子。已有后文\n```";
        let result = sanitize_completion(raw, "已有后文");
        assert_eq!(result, "新的句子。");
        assert_eq!(sanitize_completion("", "x"), "");
    }
}
