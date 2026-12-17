//! 主进程 → 渲染进程事件名与广播辅助。
//!
//! 事件名与 `src/renderer/lib/tauriApi.ts` 中的订阅表保持一一对应。

use serde::Serialize;
use tauri::{AppHandle, Emitter};

pub const EVENT_AGENT: &str = "moye://agent-event";
pub const EVENT_WORKSPACE_CHANGED: &str = "moye://workspace-changed";
pub const EVENT_DOCUMENT_CHANGED: &str = "moye://document-changed";
pub const EVENT_DOCUMENT_CONFLICT: &str = "moye://document-conflict";
pub const EVENT_DOCUMENT_OPENED: &str = "moye://document-opened";
pub const EVENT_SETTINGS_CHANGED: &str = "moye://settings-changed";
#[allow(dead_code)]
pub const EVENT_TOAST: &str = "moye://toast";
pub const EVENT_CLOSE_REQUESTED: &str = "moye://close-requested";
#[allow(dead_code)]
pub const EVENT_UPDATE_CHANGED: &str = "moye://update-changed";
#[allow(dead_code)]
pub const EVENT_EDITOR_REQUEST: &str = "moye://editor-request";

/// 向主窗口广播事件；窗口尚未就绪时忽略失败。
pub fn emit<T: Serialize + Clone>(app: &AppHandle, event: &str, payload: T) -> bool {
    app.emit(event, payload).is_ok()
}

/// 广播 toast。
#[allow(dead_code)]
pub fn toast(app: &AppHandle, message: &str, tone: &str) {
    let _ = emit(
        app,
        EVENT_TOAST,
        serde_json::json!({ "message": message, "tone": tone }),
    );
}
