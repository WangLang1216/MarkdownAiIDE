//! 编辑器桥：主进程向渲染端编辑器发起 sync / apply / reveal 请求并等待响应。
//!
//! 协议与 Electron 版 `src/main/bridge.ts` 一致：请求带 requestId，渲染端通过
//! `bridge_respond` 命令回传响应；未确认不代表已应用。

use crate::error::{AppError, AppResult};
use crate::events::{emit, EVENT_EDITOR_REQUEST};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;
use tauri::AppHandle;
use tokio::sync::oneshot;

#[allow(dead_code)] // Agent 变更应用里程碑接入后启用
const DEFAULT_TIMEOUT_MS: u64 = 8000;

pub struct EditorBridge {
    pending: Mutex<HashMap<String, oneshot::Sender<Value>>>,
}

impl Default for EditorBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl EditorBridge {
    pub fn new() -> Self {
        Self {
            pending: Mutex::new(HashMap::new()),
        }
    }

    /// 向渲染端发送请求并等待匹配 requestId 的响应。
    #[allow(dead_code)]
    pub async fn request(
        &self,
        app: &AppHandle,
        payload: Value,
        timeout_ms: u64,
    ) -> AppResult<Value> {
        let request_id = payload
            .get("requestId")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::invalid_input("桥接请求缺少 requestId。"))?
            .to_string();
        let (sender, receiver) = oneshot::channel();
        {
            let mut pending = self.pending.lock().unwrap();
            pending.insert(request_id.clone(), sender);
        }
        if !emit(app, EVENT_EDITOR_REQUEST, payload) {
            self.pending.lock().unwrap().remove(&request_id);
            return Err(AppError::new("CAPABILITY_MISSING", "编辑器尚未就绪。"));
        }
        let timeout = Duration::from_millis(timeout_ms.max(200));
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(response)) => Ok(response),
            Ok(Err(_)) => Err(AppError::new("UNKNOWN", "编辑器响应通道已关闭。")),
            Err(_) => {
                self.pending.lock().unwrap().remove(&request_id);
                Err(AppError::new("UNKNOWN", "编辑器响应超时。"))
            }
        }
    }

    /// 处理渲染端回传的响应。
    pub fn handle_response(&self, response: &Value) -> bool {
        let Some(request_id) = response.get("requestId").and_then(Value::as_str) else {
            return false;
        };
        let sender = self.pending.lock().unwrap().remove(request_id);
        match sender {
            Some(sender) => sender.send(response.clone()).is_ok(),
            None => false,
        }
    }

    /// 请求渲染端同步指定文稿的最新缓冲区文本。
    #[allow(dead_code)]
    pub async fn sync_text(&self, app: &AppHandle, document_id: &str) -> AppResult<String> {
        let response = self
            .request(
                app,
                json!({
                    "requestId": crate::utils::new_id("req"),
                    "type": "sync",
                    "documentId": document_id
                }),
                DEFAULT_TIMEOUT_MS,
            )
            .await?;
        if response.get("ok").and_then(Value::as_bool) == Some(true) {
            return Ok(response
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string());
        }
        Err(AppError::new("UNKNOWN", "编辑器未能同步当前文稿。"))
    }
}
