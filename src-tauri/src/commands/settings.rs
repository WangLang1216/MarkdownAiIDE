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
    crate::web::status(&settings, &state.secrets)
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

/// 联网检索连通性测试：按当前配置检索 3 条结果。
#[tauri::command]
pub async fn web_test(state: State<'_, AppState>, query: String) -> AppResult<Value> {
    let keyword = query.trim();
    let keyword = if keyword.is_empty() {
        "今天的科技新闻"
    } else {
        keyword
    };
    let settings = state.settings.lock().unwrap().get();
    crate::web::search(&settings, &state.secrets, keyword, &json!({ "limit": 3 })).await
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

/// 选择 Typora 主题 CSS 并导入：返回 `{ theme, report }`，取消选择时返回 null。
#[tauri::command]
pub async fn themes_import(app: tauri::AppHandle, state: State<'_, AppState>) -> AppResult<Value> {
    let Some(path) = crate::commands::pick_file(
        &app,
        "选择 Typora 主题 CSS",
        vec![("CSS 主题".to_string(), vec!["css".to_string()])],
    )
    .await
    else {
        return Ok(Value::Null);
    };
    state.themes.import_css(&path)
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
