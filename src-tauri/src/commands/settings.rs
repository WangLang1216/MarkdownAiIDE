//! 设置、模型 Provider、联网配置、写作风格与主题相关 commands。

use crate::commands::to_value;
use crate::error::{AppError, AppResult};
use crate::events::{emit, EVENT_SETTINGS_CHANGED};
use crate::providers;
use crate::secrets::WEB_SECRET_REF;
use crate::state::AppState;
use serde_json::{json, Value};
use tauri::State;

/* -------------------------------- 设置 -------------------------------- */

#[tauri::command]
pub async fn settings_get(state: State<'_, AppState>) -> AppResult<Value> {
    Ok(state.settings.lock().unwrap().get())
}

#[tauri::command]
pub async fn settings_update(state: State<'_, AppState>, patch: Value) -> AppResult<Value> {
    let next = state.settings.lock().unwrap().update(&patch)?;
    let _ = emit(&state.app, EVENT_SETTINGS_CHANGED, next.clone());
    Ok(next)
}

#[tauri::command]
pub async fn settings_reset(state: State<'_, AppState>) -> AppResult<Value> {
    let next = state.settings.lock().unwrap().reset()?;
    let _ = emit(&state.app, EVENT_SETTINGS_CHANGED, next.clone());
    Ok(next)
}

/* ------------------------------- Provider ------------------------------ */

#[tauri::command]
pub async fn providers_list(state: State<'_, AppState>) -> AppResult<Value> {
    let list = state.providers.lock().unwrap().list(&state.secrets);
    to_value(list)
}

#[tauri::command]
pub async fn providers_save(state: State<'_, AppState>, input: Value) -> AppResult<Value> {
    let saved = state
        .providers
        .lock()
        .unwrap()
        .save(&input, &state.secrets)?;
    to_value(saved)
}

#[tauri::command]
pub async fn providers_remove(state: State<'_, AppState>, provider_id: String) -> AppResult<()> {
    state
        .providers
        .lock()
        .unwrap()
        .remove(&provider_id, &state.secrets)
}

#[tauri::command]
pub async fn providers_test(state: State<'_, AppState>, provider_id: String) -> AppResult<Value> {
    let config = state.providers.lock().unwrap().get(&provider_id)?;
    let result = providers::test_config(&config, &state.secrets).await?;
    to_value(result)
}

#[tauri::command]
pub async fn providers_set_default(
    state: State<'_, AppState>,
    provider_id: String,
) -> AppResult<Value> {
    let list = state
        .providers
        .lock()
        .unwrap()
        .set_default(&provider_id, &state.secrets)?;
    to_value(list)
}

/* -------------------------------- 联网 -------------------------------- */

fn build_web_status(state: &AppState) -> Value {
    let settings = state.settings.lock().unwrap().get();
    let enabled = settings
        .pointer("/web/enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let provider = settings
        .pointer("/web/provider")
        .and_then(Value::as_str)
        .unwrap_or("tavily")
        .to_string();
    let endpoint = settings
        .pointer("/web/endpoint")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let allow_fetch = settings
        .pointer("/web/allowFetch")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let allow_browser = settings
        .pointer("/web/allowBrowser")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let has_secret = provider == "searxng" || state.secrets.has(WEB_SECRET_REF);
    let ready = enabled && ((provider == "searxng" && !endpoint.is_empty()) || has_secret);
    json!({
        "enabled": enabled,
        "provider": provider,
        "hasSecret": if provider == "searxng" { false } else { has_secret },
        "endpoint": endpoint,
        "allowFetch": allow_fetch,
        "allowBrowser": allow_browser,
        "ready": ready
    })
}

#[tauri::command]
pub async fn web_status(state: State<'_, AppState>) -> AppResult<Value> {
    Ok(build_web_status(state.inner()))
}

#[tauri::command]
pub async fn web_save_secret(state: State<'_, AppState>, secret: String) -> AppResult<Value> {
    let value = secret.trim();
    if value.is_empty() {
        return Err(AppError::invalid_input("搜索密钥不能为空。"));
    }
    state.secrets.set(WEB_SECRET_REF, value)?;
    Ok(build_web_status(state.inner()))
}

#[tauri::command]
pub async fn web_clear_secret(state: State<'_, AppState>) -> AppResult<Value> {
    state.secrets.delete(WEB_SECRET_REF)?;
    Ok(build_web_status(state.inner()))
}

/// 联网检索连通性测试：Tauri 分支尚未接入搜索服务实现，返回明确错误。
#[tauri::command]
pub async fn web_test(_state: State<'_, AppState>, query: String) -> AppResult<Value> {
    Err(AppError::new(
        "PROVIDER_NOT_CONFIGURED",
        format!(
            "联网检索在 Tauri 分支中待接入（已收到查询：{}）。",
            query.chars().take(40).collect::<String>()
        ),
    ))
}

/* -------------------------------- 风格 -------------------------------- */

#[tauri::command]
pub async fn styles_list(state: State<'_, AppState>) -> AppResult<Value> {
    Ok(state.styles.lock().unwrap().list())
}

#[tauri::command]
pub async fn styles_save(state: State<'_, AppState>, input: Value) -> AppResult<Value> {
    state.styles.lock().unwrap().save(&input)
}

#[tauri::command]
pub async fn styles_remove(state: State<'_, AppState>, profile_id: String) -> AppResult<()> {
    state.styles.lock().unwrap().remove(&profile_id)
}

/* -------------------------------- 主题 -------------------------------- */

#[tauri::command]
pub async fn themes_list(state: State<'_, AppState>) -> AppResult<Value> {
    Ok(state.themes.list())
}

#[tauri::command]
pub async fn themes_import() -> AppResult<Value> {
    Ok(Value::Null)
}

#[tauri::command]
pub async fn themes_activate(state: State<'_, AppState>, theme_id: String) -> AppResult<Value> {
    let mut settings = state.settings.lock().unwrap();
    state.themes.activate(&theme_id, &mut settings)
}

#[tauri::command]
pub async fn themes_remove(state: State<'_, AppState>, theme_id: String) -> AppResult<Value> {
    let mut settings = state.settings.lock().unwrap();
    state.themes.remove(&theme_id, &mut settings)
}

#[tauri::command]
pub async fn themes_css(state: State<'_, AppState>, theme_id: String) -> AppResult<String> {
    state.themes.css(&theme_id)
}
