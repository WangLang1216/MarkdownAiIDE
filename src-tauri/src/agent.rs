//! 基础 Agent 服务：任务生命周期、问答/文本回复、历史与取消。
//!
//! 本分支实现最小可用闭环：提问由 Provider 生成回复并通过 `TaskEvent` 推送。
//! 带工具调用、提案审阅与多文件事务的完整 Agent 在路线 A 的后续里程碑补齐；
//! 编辑模式当前同样返回文本回复，不静默改动文稿。

use crate::error::{AppError, AppResult};
use crate::events::{emit, EVENT_AGENT};
use crate::paths::AppPaths;
use crate::providers::ProviderConfig;
use crate::secrets::SecretService;
use crate::utils::{atomic_write_file, new_id, now_millis};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::{Arc, Mutex};
use tauri::AppHandle;

/// 运行中的任务状态。
struct TaskRecord {
    summary: Value,
    phase: String,
    text: String,
    status: String,
}

/// 任务表、历史与取消标记在线程间共享。
type TaskMap = Arc<Mutex<HashMap<String, TaskRecord>>>;
type HistoryMap = Arc<Mutex<HashMap<String, Vec<Value>>>>;
type CancelSet = Arc<Mutex<HashSet<String>>>;

/// 维护任务表与对话历史。
pub struct AgentService {
    paths: AppPaths,
    tasks: TaskMap,
    cancelled: CancelSet,
    history: HistoryMap,
}

impl AgentService {
    pub fn new(paths: AppPaths) -> Self {
        let history: HistoryMap = Arc::new(Mutex::new(HashMap::new()));
        if let Ok(raw) = fs::read_to_string(paths.user_data.join("agent-history.json")) {
            if let Ok(map) = serde_json::from_str::<HashMap<String, Vec<Value>>>(&raw) {
                *history.lock().unwrap() = map;
            }
        }
        Self {
            paths,
            tasks: Arc::new(Mutex::new(HashMap::new())),
            cancelled: Arc::new(Mutex::new(HashSet::new())),
            history,
        }
    }

    fn key_for(document_id: Option<&str>) -> String {
        document_id.unwrap_or("workspace").to_string()
    }

    pub fn history(&self, document_id: Option<&str>, offset: usize) -> Vec<Value> {
        let key = Self::key_for(document_id);
        let map = self.history.lock().unwrap();
        let list = map.get(&key).cloned().unwrap_or_default();
        list.into_iter().skip(offset).take(20).collect()
    }

    pub fn delete_history(&self, document_id: Option<&str>, ids: Option<&[String]>) {
        let key = Self::key_for(document_id);
        {
            let mut map = self.history.lock().unwrap();
            let Some(list) = map.get_mut(&key) else {
                return;
            };
            match ids {
                Some(targets) => {
                    list.retain(|snapshot| {
                        let id = snapshot
                            .pointer("/task/taskId")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        !targets.iter().any(|target| target == id)
                    });
                }
                None => list.clear(),
            }
            if list.is_empty() {
                map.remove(&key);
            }
        }
        self.persist_history();
    }

    pub fn snapshot(&self, task_id: &str) -> Option<Value> {
        let tasks = self.tasks.lock().unwrap();
        tasks.get(task_id).map(|record| {
            json!({
                "task": record.summary,
                "phase": record.phase,
                "text": record.text,
                "toolLog": [],
                "clarification": null,
                "proposalId": null,
                "error": null
            })
        })
    }

    pub fn cancel(&self, task_id: &str) {
        self.cancelled.lock().unwrap().insert(task_id.to_string());
        if let Some(record) = self.tasks.lock().unwrap().get_mut(task_id) {
            record.status = "cancelled".to_string();
            record.phase = "cancelled".to_string();
            if let Some(task) = record
                .summary
                .get_mut("task")
                .and_then(Value::as_object_mut)
            {
                task.insert("status".to_string(), json!("cancelled"));
            }
        }
    }

    /// 启动一次问答任务，异步调用 Provider 并通过事件流推送结果。
    pub fn start(
        &self,
        app: AppHandle,
        input: &Value,
        provider: ProviderConfig,
        secrets: Arc<SecretService>,
        context: Option<String>,
    ) -> AppResult<String> {
        let prompt = input
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if prompt.is_empty() {
            return Err(AppError::invalid_input("先写下想让 AI 做的事。"));
        }
        let document_id = input
            .get("documentId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let document_title = input
            .get("documentTitle")
            .and_then(Value::as_str)
            .unwrap_or("文稿")
            .to_string();
        let task_id = new_id("task");
        let summary = json!({
            "taskId": task_id,
            "documentId": document_id,
            "documentTitle": document_title,
            "prompt": prompt.chars().take(120).collect::<String>(),
            "status": "running",
            "createdAt": now_millis()
        });
        let record = TaskRecord {
            summary: summary.clone(),
            phase: "preparing".to_string(),
            text: String::new(),
            status: "running".to_string(),
        };
        self.tasks.lock().unwrap().insert(task_id.clone(), record);
        let sequence = Arc::new(Mutex::new(0u64));
        emit_task_event(
            &app,
            &task_id,
            &sequence,
            json!({ "type": "started", "task": summary }),
        );
        emit_task_event(
            &app,
            &task_id,
            &sequence,
            json!({ "type": "phase", "phase": "thinking", "label": "思考中" }),
        );
        let service_prompt = build_prompt(&prompt, context.as_deref());
        let task_id_for_worker = task_id.clone();
        let tasks = Arc::clone(&self.tasks);
        let cancelled = Arc::clone(&self.cancelled);
        let history = Arc::clone(&self.history);
        let history_file = self.paths.user_data.join("agent-history.json");
        let summary_worker = summary.clone();
        tauri::async_runtime::spawn(async move {
            let result =
                crate::providers::chat_completion(&provider, &secrets, &service_prompt, 1024).await;
            if cancelled.lock().unwrap().contains(&task_id_for_worker) {
                return;
            }
            match result {
                Ok(reply) => {
                    let reply = reply.trim().to_string();
                    let text = if reply.is_empty() {
                        "（模型没有返回内容）".to_string()
                    } else {
                        reply
                    };
                    emit_task_event(
                        &app,
                        &task_id_for_worker,
                        &sequence,
                        json!({ "type": "text_delta", "text": text }),
                    );
                    emit_task_event(
                        &app,
                        &task_id_for_worker,
                        &sequence,
                        json!({ "type": "completed", "text": text }),
                    );
                    if let Some(record) = tasks.lock().unwrap().get_mut(&task_id_for_worker) {
                        record.text = text.clone();
                        record.phase = "completed".to_string();
                        record.status = "completed".to_string();
                        if let Some(task) = record
                            .summary
                            .get_mut("task")
                            .and_then(Value::as_object_mut)
                        {
                            task.insert("status".to_string(), json!("completed"));
                        }
                    }
                    let snapshot = json!({
                        "task": updated_summary(&summary_worker, "completed"),
                        "phase": "completed",
                        "text": text,
                        "toolLog": [],
                        "clarification": null,
                        "proposalId": null,
                        "error": null
                    });
                    let key = summary_worker
                        .get("documentId")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| "workspace".to_string());
                    history
                        .lock()
                        .unwrap()
                        .entry(key)
                        .or_default()
                        .insert(0, snapshot);
                    let map = history.lock().unwrap().clone();
                    let payload = serde_json::to_vec(&map).unwrap_or_default();
                    let _ = atomic_write_file(&history_file, &payload);
                }
                Err(error) => {
                    emit_task_event(
                        &app,
                        &task_id_for_worker,
                        &sequence,
                        json!({
                            "type": "failed",
                            "code": error.code,
                            "message": error.message,
                            "retryable": error.retryable
                        }),
                    );
                    if let Some(record) = tasks.lock().unwrap().get_mut(&task_id_for_worker) {
                        record.phase = "failed".to_string();
                        record.status = "failed".to_string();
                        if let Some(task) = record
                            .summary
                            .get_mut("task")
                            .and_then(Value::as_object_mut)
                        {
                            task.insert("status".to_string(), json!("failed"));
                        }
                    }
                }
            }
        });
        Ok(task_id)
    }

    fn persist_history(&self) {
        let map = self.history.lock().unwrap().clone();
        let payload = serde_json::to_vec(&map).unwrap_or_default();
        let _ = atomic_write_file(&self.paths.user_data.join("agent-history.json"), &payload);
    }
}

fn updated_summary(summary: &Value, status: &str) -> Value {
    let mut next = summary.clone();
    if let Some(task) = next.get_mut("task").and_then(Value::as_object_mut) {
        task.insert("status".to_string(), json!(status));
    }
    next
}

fn emit_task_event(app: &AppHandle, task_id: &str, sequence: &Arc<Mutex<u64>>, mut payload: Value) {
    let mut guard = sequence.lock().unwrap();
    *guard += 1;
    let seq = *guard;
    drop(guard);
    if let Some(object) = payload.as_object_mut() {
        object.insert("taskId".to_string(), json!(task_id));
        object.insert("sequence".to_string(), json!(seq));
        object.insert("timestamp".to_string(), json!(now_millis()));
    }
    let _ = emit(app, EVENT_AGENT, payload);
}

fn build_prompt(prompt: &str, context: Option<&str>) -> String {
    match context {
        Some(text) if !text.trim().is_empty() => {
            let clipped: String = text.chars().take(12_000).collect();
            format!(
                "你是小彭友的写作助手。请基于下面的文稿回答用户请求；如没有明确要求改写，只给出建议。\n\n【文稿】\n{clipped}\n\n【用户请求】\n{prompt}"
            )
        }
        _ => format!("你是小彭友的写作助手，请简洁准确地回答用户请求。\n\n【用户请求】\n{prompt}"),
    }
}
