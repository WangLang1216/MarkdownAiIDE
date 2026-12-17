//! 后台任务运行时：聚合服务句柄，供 Agent、变更事务、续写等异步流程复用。
//!
//! 所有服务以 `Arc<Mutex<...>>` 共享；调用方只在同步临界区持锁，异步等待前释放。

use crate::attachments::AttachmentService;
use crate::bridge::EditorBridge;
use crate::changes::ChangeService;
use crate::documents::{DocumentService, DocumentSnapshot};
use crate::error::AppResult;
use crate::events::{emit, EVENT_DOCUMENT_CHANGED};
use crate::paths::AppPaths;
use crate::providers::ProviderService;
use crate::references::ReferenceService;
use crate::secrets::SecretService;
use crate::settings::SettingsStore;
use crate::styles::StyleService;
use crate::workspace::WorkspaceService;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tauri::AppHandle;

/// 共享服务集合；克隆仅增加引用计数。
#[derive(Clone)]
pub struct Runtime {
    pub paths: AppPaths,
    pub settings: Arc<Mutex<SettingsStore>>,
    pub workspace: Arc<Mutex<WorkspaceService>>,
    pub documents: Arc<Mutex<DocumentService>>,
    pub secrets: Arc<SecretService>,
    pub providers: Arc<Mutex<ProviderService>>,
    pub styles: Arc<Mutex<StyleService>>,
    pub attachments: Arc<Mutex<AttachmentService>>,
    pub references: Arc<Mutex<ReferenceService>>,
    pub changes: Arc<Mutex<ChangeService>>,
    pub bridge: Arc<EditorBridge>,
}

impl Runtime {
    /// 读取当前设置快照。
    pub fn settings_value(&self) -> Value {
        self.settings.lock().unwrap().get()
    }

    /// 同步指定文稿的会话快照（若存在）。
    pub fn snapshot(&self, document_id: &str) -> AppResult<DocumentSnapshot> {
        self.documents.lock().unwrap().snapshot(document_id)
    }

    /// 与渲染端同步缓冲区：仅当编辑器返回的文本与主进程会话不一致时更新会话。
    pub async fn sync_document(
        &self,
        app: &AppHandle,
        document_id: &str,
    ) -> AppResult<DocumentSnapshot> {
        let attached = self
            .snapshot(document_id)
            .map(|snapshot| snapshot.attached)
            .unwrap_or(false);
        if attached {
            if let Ok(text) = self.bridge.sync_text(app, document_id).await {
                let current = self.snapshot(document_id)?;
                if current.text != text {
                    let updated = self.documents.lock().unwrap().update(
                        document_id,
                        &text,
                        current.revision,
                        &self.paths.sessions_dir,
                    )?;
                    self.emit_changed(app, &updated, "renderer");
                }
            }
        }
        self.snapshot(document_id)
    }

    /// 把主进程的新文本写回会话并广播给渲染端（来自编辑器桥应用的修改）。
    pub fn apply_agent_text(
        &self,
        app: &AppHandle,
        document_id: &str,
        text: &str,
    ) -> AppResult<DocumentSnapshot> {
        let current = self.snapshot(document_id)?;
        let updated = self.documents.lock().unwrap().update(
            document_id,
            text,
            current.revision,
            &self.paths.sessions_dir,
        )?;
        self.emit_changed(app, &updated, "agent");
        Ok(updated)
    }

    /// 广播 `document-changed` 事件。
    pub fn emit_changed(&self, app: &AppHandle, snapshot: &DocumentSnapshot, origin: &str) {
        let value = serde_json::to_value(snapshot).unwrap_or(Value::Null);
        let _ = emit(
            app,
            EVENT_DOCUMENT_CHANGED,
            json!({ "snapshot": value, "origin": origin }),
        );
    }
}
