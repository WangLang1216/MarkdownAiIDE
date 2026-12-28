//! 变更执行服务：提案冻结、审阅差异、授权应用、事务落账与比较恢复。
//!
//! 多文件操作不声称文件系统级原子性，而是持久化步骤账本并支持补偿恢复；
//! 所有修改都先经过结构校验与版本保护，模型输出永远不会被直接信任。

use crate::error::{AppError, AppResult};
use crate::events::{emit, EVENT_DOCUMENT_OPENED};
use crate::markdown::{self, apply_edits_to_text, build_diff, slice_utf16, utf16_len, TextEdit};
use crate::paths::AppPaths;
use crate::runtime::Runtime;
use crate::utils::{atomic_write_file, new_id, now_millis, sha256_hex, to_disk_bytes};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use tauri::AppHandle;

const MAX_DIFF_LINES: usize = 600;

/// 管理提案与事务账本。
pub struct ChangeService {
    paths: AppPaths,
    change_sets: HashMap<String, Value>,
    transactions: HashMap<String, Value>,
}

impl ChangeService {
    pub fn new(paths: AppPaths) -> Self {
        let mut service = Self {
            paths,
            change_sets: HashMap::new(),
            transactions: HashMap::new(),
        };
        service.load();
        service
    }

    fn load(&mut self) {
        let Ok(entries) = fs::read_dir(&self.paths.changes_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.ends_with(".json") {
                continue;
            }
            let Ok(raw) = fs::read_to_string(entry.path()) else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            if name.ends_with(".txn.json") {
                if let Some(id) = value.get("transactionId").and_then(Value::as_str) {
                    self.transactions.insert(id.to_string(), value);
                }
            } else if let Some(id) = value.get("changeSetId").and_then(Value::as_str) {
                self.change_sets.insert(id.to_string(), value);
            }
        }
    }

    /// 返回保留的提案清单（按创建时间倒序，最多 30 条）。
    pub fn list(&self) -> Vec<Value> {
        let mut list: Vec<Value> = self.change_sets.values().cloned().collect();
        list.sort_by(|a, b| {
            let left = b.get("createdAt").and_then(Value::as_u64).unwrap_or(0);
            let right = a.get("createdAt").and_then(Value::as_u64).unwrap_or(0);
            left.cmp(&right)
        });
        list.truncate(30);
        list
    }

    /// 按 ID 取得提案记录。
    pub fn get(&self, change_set_id: &str) -> AppResult<Value> {
        self.change_sets
            .get(change_set_id)
            .cloned()
            .ok_or_else(|| AppError::new("FILE_NOT_FOUND", "变更提案不存在或已过期。"))
    }

    fn transaction(&self, transaction_id: &str) -> AppResult<Value> {
        self.transactions
            .get(transaction_id)
            .cloned()
            .ok_or_else(|| AppError::new("FILE_NOT_FOUND", "事务记录不存在。"))
    }

    fn store_change_set(&mut self, record: Value) {
        if let Some(id) = record.get("changeSetId").and_then(Value::as_str) {
            let id = id.to_string();
            self.change_sets.insert(id.clone(), record);
            self.persist_file(&format!("{id}.json"));
        }
    }

    fn persist_file(&self, name: &str) {
        let id = name.trim_end_matches(".txn.json").trim_end_matches(".json");
        let record = if name.ends_with(".txn.json") {
            self.transactions.get(id)
        } else {
            self.change_sets.get(id)
        };
        if let Some(record) = record {
            if let Ok(raw) = serde_json::to_vec_pretty(record) {
                let _ = atomic_write_file(&self.paths.changes_dir.join(name), &raw);
            }
        }
    }

    /// 解析并冻结模型提交的提案。
    pub fn create_proposal_from_model(
        &mut self,
        runtime: &Runtime,
        task_id: &str,
        raw: &Value,
        source_ids: &[String],
        source_set_digest: Option<String>,
        style_digest: Option<String>,
    ) -> AppResult<Value> {
        let summary = raw
            .get("summary")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if summary.is_empty() || utf16_len(&summary) > 400 {
            return Err(AppError::new(
                "INVALID_PROPOSAL",
                "修改提案结构不合法：summary 不能为空且不超过 400 字。",
            ));
        }
        let raw_operations = raw
            .get("operations")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                AppError::new("INVALID_PROPOSAL", "修改提案结构不合法：缺少 operations。")
            })?;
        if raw_operations.is_empty() || raw_operations.len() > 20 {
            return Err(AppError::new(
                "INVALID_PROPOSAL",
                "修改提案结构不合法：operations 数量需在 1–20 之间。",
            ));
        }
        let mut operations: Vec<Value> = Vec::new();
        for (index, raw_op) in raw_operations.iter().enumerate() {
            let operation_id = raw_op
                .get("operationId")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("op_{}", index + 1));
            let mut op = raw_op.clone();
            validate_operation(&op)?;
            op["operationId"] = json!(operation_id);
            operations.push(op);
        }

        let mut targets: Vec<Value> = Vec::new();
        for operation in &operations {
            let kind = operation.get("kind").and_then(Value::as_str).unwrap_or("");
            if let Some(guard) = operation.get("guard") {
                let document_id = guard
                    .get("documentId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let snapshot = runtime.snapshot(document_id).map_err(|_| {
                    AppError::new(
                        "INVALID_PROPOSAL",
                        "提案引用的文档会话已失效，请重新读取文档。",
                    )
                })?;
                targets.push(json!({
                    "documentId": snapshot.document_id,
                    "workspaceId": snapshot.workspace_id,
                    "relativePath": snapshot.relative_path,
                    "title": snapshot.title,
                    "kind": kind
                }));
            } else {
                targets.push(json!({
                    "documentId": null,
                    "workspaceId": operation.get("workspaceId").cloned().unwrap_or(Value::Null),
                    "relativePath": operation.get("relativePath").cloned().unwrap_or(Value::Null),
                    "title": operation.get("relativePath").cloned().unwrap_or(Value::Null),
                    "kind": kind
                }));
            }
        }

        let risk = markdown::assess_risk(&operations);
        let change_set_id = new_id("cs");
        let record = json!({
            "changeSetId": change_set_id,
            "taskId": task_id,
            "summary": summary,
            "operations": operations,
            "proposalDigest": digest_of(&summary, &operations),
            "risk": risk,
            "targets": targets,
            "sourceIds": source_ids,
            "sourceSetDigest": source_set_digest,
            "styleDigest": style_digest,
            "status": "pending",
            "issues": [],
            "createdAt": now_millis()
        });
        self.store_change_set(record.clone());
        Ok(record)
    }

    /// 生成审阅数据：按文件分组、统一差异、表格预览与自动应用判定。
    pub fn review(&self, runtime: &Runtime, change_set_id: &str) -> AppResult<Value> {
        let change_set = self.get(change_set_id)?;
        let operations = change_set
            .get("operations")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut groups: Vec<DocGroup> = Vec::new();
        let mut issues: Vec<Value> = Vec::new();

        for operation in &operations {
            let operation_id = operation
                .get("operationId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let kind = operation
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if kind == "create_document" {
                let relative_path = operation
                    .get("relativePath")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let title = relative_path
                    .rsplit('/')
                    .next()
                    .unwrap_or(&relative_path)
                    .to_string();
                let key = format!("create:{relative_path}");
                let content = operation
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                groups.push(DocGroup {
                    key,
                    document_id: None,
                    relative_path: Some(relative_path),
                    title,
                    before: String::new(),
                    // 新建文件没有旧文本，用一次插入编辑生成完整的“新增行”差异供审阅展示
                    edits: vec![TextEdit {
                        from: 0,
                        to: 0,
                        insert: content.clone(),
                    }],
                    kinds: vec!["create_document".to_string()],
                    issues: Vec::new(),
                    table_preview: None,
                    markdown_preview: Some(content),
                });
                continue;
            }
            let document_id = operation
                .pointer("/guard/documentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let snapshot = match runtime.snapshot(&document_id) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    issues.push(json!({
                        "operationId": operation_id,
                        "code": error.code,
                        "message": error.message,
                        "severity": "error"
                    }));
                    continue;
                }
            };
            let group_index = ensure_group(&mut groups, &snapshot);
            let group = &mut groups[group_index];
            if kind == "delete_document" {
                group.kinds.push(kind);
                continue;
            }
            let context = markdown::DocumentContext {
                document_id: snapshot.document_id.clone(),
                revision: snapshot.revision,
                text: snapshot.text.clone(),
                content_hash: snapshot.content_hash.clone(),
            };
            match markdown::plan_operation(operation, &context) {
                Ok(planned) => {
                    group.kinds.push(kind.clone());
                    group.edits.extend(planned.edits.clone());
                    group.issues.extend(planned.issues.clone());
                    issues.extend(planned.issues);
                    if kind == "insert_table" {
                        if let Some(table) = operation.get("table") {
                            group.table_preview = Some(json!({
                                "header": table.get("header").cloned().unwrap_or(Value::Null),
                                "rows": table.get("rows").cloned().unwrap_or(Value::Null)
                            }));
                            if let Ok(rendered) = markdown::render_table(table) {
                                group.markdown_preview = Some(rendered);
                            }
                        }
                    } else if kind == "insert_markdown" {
                        group.markdown_preview = operation
                            .get("markdown")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                    }
                }
                Err(error) => {
                    issues.push(json!({
                        "operationId": operation_id,
                        "code": error.code,
                        "message": error.message,
                        "severity": "error"
                    }));
                }
            }
        }

        let mut files: Vec<Value> = Vec::new();
        let mut large_edit_flags: Vec<bool> = Vec::new();
        for group in &groups {
            let after = apply_edits_to_text(&group.before, &group.edits);
            let full_diff = build_diff(&group.before, &after, usize::MAX);
            let additions = full_diff.iter().filter(|line| line.kind == "add").count();
            let deletions = full_diff.iter().filter(|line| line.kind == "del").count();
            let mut display = full_diff.clone();
            display.truncate(MAX_DIFF_LINES);
            large_edit_flags.push(is_large_edit(
                &group.before,
                &group.edits,
                additions.max(deletions),
            ));
            let first_kind = group
                .kinds
                .first()
                .cloned()
                .unwrap_or_else(|| "insert_markdown".to_string());
            let mut file = json!({
                "key": group.key,
                "title": group.title,
                "relativePath": group.relative_path,
                "documentId": group.document_id,
                "kind": first_kind,
                "summary": summarize_group(&group.kinds),
                "additions": additions,
                "deletions": deletions,
                "diff": display,
                "issues": group.issues
            });
            if let Some(table) = &group.table_preview {
                file["tablePreview"] = table.clone();
            }
            if let Some(markdown) = &group.markdown_preview {
                file["markdownPreview"] = json!(markdown);
            }
            files.push(file);
        }

        if let Some(digest) = change_set.get("sourceSetDigest").and_then(Value::as_str) {
            let source_ids: Vec<String> = change_set
                .get("sourceIds")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if !source_ids.is_empty()
                && runtime.references.lock().unwrap().digest(&source_ids) != digest
            {
                issues.push(json!({
                    "operationId": null,
                    "code": "SOURCE_STALE",
                    "message": "参考材料在提案生成后发生变化，需要重新生成。",
                    "severity": "error"
                }));
            }
        }

        let risk_low = change_set.get("risk").and_then(Value::as_str) == Some("low");
        let auto_applicable = risk_low
            && files.len() == 1
            && issues.is_empty()
            && large_edit_flags.iter().all(|flag| !flag);

        let mut merged = change_set.clone();
        merged["issues"] = Value::Array(issues);
        Ok(json!({
            "changeSet": merged,
            "files": files,
            "autoApplicable": auto_applicable
        }))
    }

    /// 拒绝仍待审阅的提案。
    pub fn reject(&mut self, change_set_id: &str) -> AppResult<()> {
        let mut record = self.get(change_set_id)?;
        if record.get("status").and_then(Value::as_str) != Some("pending") {
            return Ok(());
        }
        record["status"] = json!("rejected");
        self.store_change_set(record);
        Ok(())
    }
}

/* ------------------------------ Data types ------------------------------- */

struct DocGroup {
    key: String,
    document_id: Option<String>,
    relative_path: Option<String>,
    title: String,
    before: String,
    edits: Vec<TextEdit>,
    kinds: Vec<String>,
    issues: Vec<Value>,
    table_preview: Option<Value>,
    markdown_preview: Option<String>,
}

fn ensure_group(
    groups: &mut Vec<DocGroup>,
    snapshot: &crate::documents::DocumentSnapshot,
) -> usize {
    let key = format!("doc:{}", snapshot.document_id);
    if let Some(index) = groups.iter().position(|group| group.key == key) {
        return index;
    }
    groups.push(DocGroup {
        key,
        document_id: Some(snapshot.document_id.clone()),
        relative_path: snapshot.relative_path.clone(),
        title: snapshot.title.clone(),
        before: snapshot.text.clone(),
        edits: Vec::new(),
        kinds: Vec::new(),
        issues: Vec::new(),
        table_preview: None,
        markdown_preview: None,
    });
    groups.len() - 1
}

fn summarize_group(kinds: &[String]) -> String {
    let labels = [
        ("insert_table", "插入表格"),
        ("insert_markdown", "插入内容"),
        ("replace_range", "替换文本"),
        ("create_document", "新建文档"),
        ("delete_document", "删除文档"),
    ];
    kinds
        .iter()
        .map(|kind| {
            labels
                .iter()
                .find(|(key, _)| key == kind)
                .map(|(_, label)| label.to_string())
                .unwrap_or_else(|| kind.clone())
        })
        .collect::<Vec<_>>()
        .join("、")
}

fn validate_guard(op: &Value, operation: &str) -> AppResult<()> {
    let Some(guard) = op.get("guard") else {
        return Err(AppError::new(
            "INVALID_PROPOSAL",
            format!("{operation} 缺少版本保护字段 guard。"),
        ));
    };
    let document_id = guard
        .get("documentId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let hash = guard
        .get("expectedContentHash")
        .and_then(Value::as_str)
        .unwrap_or("");
    if document_id.is_empty()
        || guard.get("baseRevision").and_then(Value::as_u64).is_none()
        || hash.len() < 8
    {
        return Err(AppError::new(
            "INVALID_PROPOSAL",
            format!("{operation} 的 guard 字段不完整。"),
        ));
    }
    Ok(())
}

fn validate_operation(op: &Value) -> AppResult<()> {
    let kind = op.get("kind").and_then(Value::as_str).unwrap_or("");
    match kind {
        "insert_table" => {
            validate_guard(op, "insert_table")?;
            let anchor = op
                .get("anchor")
                .ok_or_else(|| AppError::new("INVALID_PROPOSAL", "insert_table 缺少 anchor。"))?;
            if !anchor.get("position").is_some() {
                return Err(AppError::new("INVALID_PROPOSAL", "anchor 缺少 position。"));
            }
            let table = op.get("table").cloned().unwrap_or(Value::Null);
            markdown::assert_valid_table(&table)?;
        }
        "insert_markdown" => {
            validate_guard(op, "insert_markdown")?;
            if op.get("anchor").is_none() {
                return Err(AppError::new(
                    "INVALID_PROPOSAL",
                    "insert_markdown 缺少 anchor。",
                ));
            }
            let markdown = op.get("markdown").and_then(Value::as_str).unwrap_or("");
            if markdown.trim().is_empty() || utf16_len(markdown) > 200_000 {
                return Err(AppError::new(
                    "INVALID_PROPOSAL",
                    "insert_markdown 的 markdown 不能为空且不超过 200000 字符。",
                ));
            }
        }
        "replace_range" => {
            validate_guard(op, "replace_range")?;
            if op.get("from").and_then(Value::as_u64).is_none()
                || op.get("to").and_then(Value::as_u64).is_none()
                || !op
                    .get("expectedOldText")
                    .map(Value::is_string)
                    .unwrap_or(false)
                || op.get("newText").and_then(Value::as_str).is_none()
            {
                return Err(AppError::new(
                    "INVALID_PROPOSAL",
                    "replace_range 缺少范围或文本字段。",
                ));
            }
        }
        "create_document" => {
            let workspace_id = op.get("workspaceId").and_then(Value::as_str).unwrap_or("");
            let relative_path = op.get("relativePath").and_then(Value::as_str).unwrap_or("");
            if workspace_id.is_empty()
                || relative_path.is_empty()
                || op.get("content").and_then(Value::as_str).is_none()
            {
                return Err(AppError::new(
                    "INVALID_PROPOSAL",
                    "create_document 缺少工作区、路径或内容。",
                ));
            }
            if op.get("ifExists").and_then(Value::as_str) != Some("fail") {
                return Err(AppError::new(
                    "INVALID_PROPOSAL",
                    "create_document 的 ifExists 必须为 fail。",
                ));
            }
        }
        "delete_document" => {
            validate_guard(op, "delete_document")?;
            if op.get("recovery").and_then(Value::as_str) != Some("trash_or_recovery") {
                return Err(AppError::new(
                    "INVALID_PROPOSAL",
                    "delete_document 的 recovery 必须为 trash_or_recovery。",
                ));
            }
        }
        _ => {
            return Err(AppError::new(
                "INVALID_PROPOSAL",
                format!("未知的变更操作类型：{kind}"),
            ))
        }
    }
    Ok(())
}

fn digest_of(summary: &str, operations: &[Value]) -> String {
    let cleaned: Vec<Value> = operations
        .iter()
        .map(|operation| {
            let mut clone = operation.clone();
            if let Some(object) = clone.as_object_mut() {
                object.remove("operationId");
            }
            clone
        })
        .collect();
    let payload = json!({ "summary": summary.trim(), "operations": cleaned });
    sha256_hex(
        serde_json::to_string(&payload)
            .unwrap_or_default()
            .as_bytes(),
    )
}

/// 判断编辑是否超过辅助审批允许的行数、字符数或正文改写比例。
fn is_large_edit(before: &str, edits: &[TextEdit], changed_lines: usize) -> bool {
    if changed_lines >= 20 {
        return true;
    }
    let mut changed_characters = 0usize;
    let mut removed_characters = 0usize;
    for edit in edits {
        let removed: Vec<u16> = slice_utf16(before, edit.from, edit.to)
            .encode_utf16()
            .collect();
        let inserted: Vec<u16> = edit.insert.encode_utf16().collect();
        let mut head = 0usize;
        let mut removed_end = removed.len();
        let mut inserted_end = inserted.len();
        while head < removed_end && head < inserted_end && removed[head] == inserted[head] {
            head += 1;
        }
        while removed_end > head
            && inserted_end > head
            && removed[removed_end - 1] == inserted[inserted_end - 1]
        {
            removed_end -= 1;
            inserted_end -= 1;
        }
        changed_characters += removed_end.max(inserted_end).saturating_sub(head);
        removed_characters += removed_end.saturating_sub(head);
        if changed_characters >= 1200 {
            return true;
        }
    }
    let before_len = utf16_len(before);
    before_len >= 200 && removed_characters * 2 >= before_len
}

/* ---------------------------- Applying changes --------------------------- */

struct TextBatch {
    document_id: String,
    operations: Vec<Value>,
    edits: Vec<TextEdit>,
    after_text: String,
    revision: u64,
    content_hash: String,
}

fn operation_result(
    operation: &Value,
    status: &str,
    message: &str,
    relative_path: Option<&str>,
    document_id: Option<&str>,
    revision: Option<u64>,
) -> Value {
    let mut value = json!({
        "operationId": operation.get("operationId").cloned().unwrap_or(Value::Null),
        "kind": operation.get("kind").cloned().unwrap_or(Value::Null),
        "status": status,
        "message": message,
        "relativePath": relative_path,
        "documentId": document_id
    });
    if let Some(revision) = revision {
        value["revision"] = json!(revision);
    }
    value
}

fn step_index(transaction: &Value, operation_id: &str) -> Option<usize> {
    transaction
        .get("steps")
        .and_then(Value::as_array)?
        .iter()
        .position(|step| step.get("operationId").and_then(Value::as_str) == Some(operation_id))
}

fn set_step(transaction: &mut Value, index: usize, patch: Value) {
    if let Some(step) = transaction
        .get_mut("steps")
        .and_then(Value::as_array_mut)
        .and_then(|steps| steps.get_mut(index))
    {
        if let (Some(target), Some(patch_map)) = (step.as_object_mut(), patch.as_object()) {
            for (key, value) in patch_map {
                target.insert(key.clone(), value.clone());
            }
        }
    }
}

/// 解析文本类操作并按文档合并为批次，规划失败时不写任何文件。
fn prepare_text_batches(runtime: &Runtime, operations: &[Value]) -> AppResult<Vec<TextBatch>> {
    let mut order: Vec<String> = Vec::new();
    let mut grouped: HashMap<String, Vec<Value>> = HashMap::new();
    for operation in operations {
        let kind = operation.get("kind").and_then(Value::as_str).unwrap_or("");
        if !matches!(kind, "insert_table" | "insert_markdown" | "replace_range") {
            continue;
        }
        let document_id = operation
            .pointer("/guard/documentId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !grouped.contains_key(&document_id) {
            order.push(document_id.clone());
        }
        grouped
            .entry(document_id)
            .or_default()
            .push(operation.clone());
    }
    let mut batches = Vec::new();
    for document_id in order {
        let list = grouped.remove(&document_id).unwrap_or_default();
        let snapshot = runtime.snapshot(&document_id)?;
        for operation in &list {
            let base_revision = operation
                .pointer("/guard/baseRevision")
                .and_then(Value::as_u64)
                .unwrap_or(u64::MAX);
            let expected_hash = operation
                .pointer("/guard/expectedContentHash")
                .and_then(Value::as_str)
                .unwrap_or("");
            if base_revision != snapshot.revision || expected_hash != snapshot.content_hash {
                return Err(AppError::new(
                    "REVISION_CONFLICT",
                    "文档在提案生成后已被修改，请重新读取并生成提案。",
                ));
            }
        }
        let context = markdown::DocumentContext {
            document_id: snapshot.document_id.clone(),
            revision: snapshot.revision,
            text: snapshot.text.clone(),
            content_hash: snapshot.content_hash.clone(),
        };
        let mut edits: Vec<TextEdit> = Vec::new();
        for operation in &list {
            let planned = markdown::plan_operation(operation, &context)?;
            edits.extend(planned.edits);
        }
        markdown::assert_no_overlap(&edits)?;
        let after_text = apply_edits_to_text(&snapshot.text, &edits);
        batches.push(TextBatch {
            document_id,
            operations: list,
            edits,
            after_text,
            revision: snapshot.revision,
            content_hash: snapshot.content_hash,
        });
    }
    Ok(batches)
}

fn backup_before(
    path: Option<&std::path::Path>,
    operation_id: &str,
    recovery_dir: &std::path::Path,
) -> Option<String> {
    let path = path?;
    let dir = recovery_dir.join("transactions");
    fs::create_dir_all(&dir).ok()?;
    let file_name = path
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| "draft.md".to_string());
    let target = dir.join(format!("{}-{operation_id}-{file_name}", now_millis()));
    fs::copy(path, &target).ok()?;
    Some(target.to_string_lossy().to_string())
}

fn backup_text(text: &str, operation_id: &str, recovery_dir: &std::path::Path) -> Option<String> {
    let dir = recovery_dir.join("transactions");
    fs::create_dir_all(&dir).ok()?;
    let target = dir.join(format!("{}-{operation_id}-draft.md", now_millis()));
    atomic_write_file(&target, text.as_bytes()).ok()?;
    Some(target.to_string_lossy().to_string())
}

/// 更新账本并持久化。
fn save_transaction(runtime: &Runtime, transaction: &Value) {
    if let Some(id) = transaction.get("transactionId").and_then(Value::as_str) {
        let id = id.to_string();
        let mut guard = runtime.changes.lock().unwrap();
        if let Some(raw) = serde_json::to_vec_pretty(transaction).ok() {
            let _ = atomic_write_file(
                &guard.paths.changes_dir.join(format!("{id}.txn.json")),
                &raw,
            );
        }
        guard.transactions.insert(id, transaction.clone());
    }
}

fn save_change_set(runtime: &Runtime, record: &Value) {
    if let Some(id) = record.get("changeSetId").and_then(Value::as_str) {
        let id = id.to_string();
        let mut guard = runtime.changes.lock().unwrap();
        if let Some(raw) = serde_json::to_vec_pretty(record).ok() {
            let _ = atomic_write_file(&guard.paths.changes_dir.join(format!("{id}.json")), &raw);
        }
        guard.change_sets.insert(id, record.clone());
    }
}

/// 用户确认后执行提案：冻结校验、文本事务、新建与删除，并记录步骤账本。
pub async fn accept(
    runtime: &Runtime,
    app: &AppHandle,
    change_set_id: &str,
    proposal_digest: &str,
) -> AppResult<Value> {
    let change_set = runtime.changes.lock().unwrap().get(change_set_id)?;
    if change_set.get("status").and_then(Value::as_str) != Some("pending") {
        return Ok(json!({
            "status": "failed",
            "transactionId": null,
            "results": [],
            "message": "该提案已被处理，不能重复应用。"
        }));
    }
    if change_set.get("proposalDigest").and_then(Value::as_str) != Some(proposal_digest) {
        return Err(AppError::new(
            "INVALID_PROPOSAL",
            "提案内容已变化，请重新审阅。",
        ));
    }
    let source_ids: Vec<String> = change_set
        .get("sourceIds")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if let Some(digest) = change_set.get("sourceSetDigest").and_then(Value::as_str) {
        if !source_ids.is_empty()
            && runtime.references.lock().unwrap().digest(&source_ids) != digest
        {
            return Err(AppError::new(
                "SOURCE_STALE",
                "参考材料已变化，原提案失效，请重新生成。",
            ));
        }
    }
    let operations = change_set
        .get("operations")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let transaction_id = new_id("txn");
    let steps: Vec<Value> = operations
        .iter()
        .map(|operation| {
            json!({
                "operationId": operation.get("operationId").cloned().unwrap_or(Value::Null),
                "kind": operation.get("kind").cloned().unwrap_or(Value::Null),
                "relativePath": null,
                "workspaceId": operation.get("workspaceId").cloned().unwrap_or(Value::Null),
                "documentId": operation.pointer("/guard/documentId").cloned().unwrap_or(Value::Null),
                "beforeHash": null,
                "afterHash": null,
                "backupPath": null,
                "status": "pending"
            })
        })
        .collect();
    let mut transaction = json!({
        "transactionId": transaction_id,
        "changeSetId": change_set_id,
        "createdAt": now_millis(),
        "status": "prepared",
        "steps": steps
    });
    save_transaction(runtime, &transaction);

    let prepared = prepare_text_batches(runtime, &operations);
    let mut batches = match prepared {
        Ok(batches) => batches,
        Err(error) => {
            transaction["status"] = json!("recovery_needed");
            save_transaction(runtime, &transaction);
            let mut failed_set = change_set.clone();
            failed_set["status"] = json!("failed");
            save_change_set(runtime, &failed_set);
            let results: Vec<Value> = operations
                .iter()
                .map(|operation| {
                    operation_result(
                        operation,
                        "failed",
                        &error.message,
                        None,
                        operation
                            .pointer("/guard/documentId")
                            .and_then(Value::as_str),
                        None,
                    )
                })
                .collect();
            return Ok(json!({
                "status": "conflict",
                "transactionId": transaction_id,
                "results": results,
                "message": error.message
            }));
        }
    };
    // 在文本执行前，与各活动编辑器同步缓冲区
    for batch in batches.iter() {
        let _ = runtime.sync_document(app, &batch.document_id).await;
    }
    // 同步后再复核一次版本与规划（缓冲区可能已变化）
    for batch in batches.iter_mut() {
        let refreshed = prepare_single_batch(runtime, &batch.operations)?;
        batch.edits = refreshed.edits;
        batch.after_text = refreshed.after_text;
        batch.revision = refreshed.revision;
        batch.content_hash = refreshed.content_hash;
    }

    transaction["status"] = json!("applying");
    let mut results: Vec<Value> = Vec::new();
    let mut stopped = false;
    let mut conflict_flag = false;

    // 1. 文本修改
    for batch in &batches {
        if stopped {
            for operation in &batch.operations {
                if let Some(index) = step_index(
                    &transaction,
                    operation
                        .get("operationId")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                ) {
                    set_step(&mut transaction, index, json!({ "status": "skipped" }));
                }
                results.push(operation_result(
                    operation,
                    "skipped",
                    "前序步骤失败，未执行。",
                    None,
                    Some(&batch.document_id),
                    None,
                ));
            }
            continue;
        }
        let outcome = apply_text_batch(runtime, app, batch, &mut transaction).await;
        match outcome {
            Ok(snapshot) => {
                for operation in &batch.operations {
                    let op_id = operation
                        .get("operationId")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if let Some(index) = step_index(&transaction, op_id) {
                        set_step(&mut transaction, index, json!({ "status": "applied" }));
                    }
                    results.push(operation_result(
                        operation,
                        "applied",
                        &format!("已修改 {}", snapshot.title),
                        snapshot.relative_path.as_deref(),
                        Some(&snapshot.document_id),
                        Some(snapshot.revision),
                    ));
                }
            }
            Err(error) => {
                stopped = true;
                if error.code == "REVISION_CONFLICT"
                    || error.message.contains("冲突")
                    || error.message.contains("版本")
                {
                    conflict_flag = true;
                }
                for operation in &batch.operations {
                    let op_id = operation
                        .get("operationId")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if let Some(index) = step_index(&transaction, op_id) {
                        set_step(
                            &mut transaction,
                            index,
                            json!({ "status": "failed", "message": error.message }),
                        );
                    }
                    results.push(operation_result(
                        operation,
                        "failed",
                        &error.message,
                        None,
                        Some(&batch.document_id),
                        None,
                    ));
                }
            }
        }
        save_transaction(runtime, &transaction);
    }

    // 2. 新建文档
    for operation in operations
        .iter()
        .filter(|op| op.get("kind").and_then(Value::as_str) == Some("create_document"))
    {
        let op_id = operation
            .get("operationId")
            .and_then(Value::as_str)
            .unwrap_or("");
        if stopped {
            if let Some(index) = step_index(&transaction, op_id) {
                set_step(&mut transaction, index, json!({ "status": "skipped" }));
            }
            results.push(operation_result(
                operation,
                "skipped",
                "前序步骤失败，未执行。",
                None,
                None,
                None,
            ));
            continue;
        }
        match execute_create(runtime, app, operation, &mut transaction) {
            Ok(result) => {
                if let Some(index) = step_index(&transaction, op_id) {
                    set_step(&mut transaction, index, json!({ "status": "applied" }));
                }
                results.push(result);
            }
            Err(error) => {
                stopped = true;
                if let Some(index) = step_index(&transaction, op_id) {
                    set_step(
                        &mut transaction,
                        index,
                        json!({ "status": "failed", "message": error.message }),
                    );
                }
                results.push(operation_result(
                    operation,
                    "failed",
                    &error.message,
                    None,
                    None,
                    None,
                ));
            }
        }
        save_transaction(runtime, &transaction);
    }

    // 3. 删除文档（最后执行，减少不可逆影响）
    for operation in operations
        .iter()
        .filter(|op| op.get("kind").and_then(Value::as_str) == Some("delete_document"))
    {
        let op_id = operation
            .get("operationId")
            .and_then(Value::as_str)
            .unwrap_or("");
        if stopped {
            if let Some(index) = step_index(&transaction, op_id) {
                set_step(&mut transaction, index, json!({ "status": "skipped" }));
            }
            results.push(operation_result(
                operation,
                "skipped",
                "前序步骤失败，未执行。",
                None,
                None,
                None,
            ));
            continue;
        }
        match execute_delete(runtime, app, operation, &mut transaction) {
            Ok(result) => {
                if let Some(index) = step_index(&transaction, op_id) {
                    set_step(&mut transaction, index, json!({ "status": "applied" }));
                }
                results.push(result);
            }
            Err(error) => {
                stopped = true;
                if error.code == "REVISION_CONFLICT"
                    || error.message.contains("冲突")
                    || error.message.contains("版本")
                {
                    conflict_flag = true;
                }
                if let Some(index) = step_index(&transaction, op_id) {
                    set_step(
                        &mut transaction,
                        index,
                        json!({ "status": "failed", "message": error.message }),
                    );
                }
                results.push(operation_result(
                    operation,
                    "failed",
                    &error.message,
                    None,
                    operation
                        .pointer("/guard/documentId")
                        .and_then(Value::as_str),
                    None,
                ));
            }
        }
        save_transaction(runtime, &transaction);
    }

    let applied_count = results
        .iter()
        .filter(|item| item.get("status").and_then(Value::as_str) == Some("applied"))
        .count();
    let failed = results
        .iter()
        .any(|item| item.get("status").and_then(Value::as_str) == Some("failed"));
    let status = if failed {
        if applied_count > 0 {
            "partially_applied"
        } else if conflict_flag {
            "conflict"
        } else {
            "failed"
        }
    } else {
        "applied"
    };
    transaction["status"] = json!(match status {
        "applied" => "committed",
        "partially_applied" => "partially_applied",
        _ => "recovery_needed",
    });
    let mut updated_set = change_set.clone();
    updated_set["status"] = json!(match status {
        "applied" => "applied",
        "partially_applied" => "partially_applied",
        _ => "failed",
    });
    save_transaction(runtime, &transaction);
    save_change_set(runtime, &updated_set);

    let message = match status {
        "applied" => format!("已应用 {applied_count} 项修改"),
        "partially_applied" => {
            format!("部分修改已应用（{applied_count} 项成功），失败项保留在事务记录中。")
        }
        _ => "修改未应用，请查看失败原因。".to_string(),
    };
    Ok(json!({
        "status": status,
        "transactionId": transaction_id,
        "results": results,
        "message": message
    }))
}

fn prepare_single_batch(runtime: &Runtime, operations: &[Value]) -> AppResult<TextBatch> {
    let document_id = operations[0]
        .pointer("/guard/documentId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let snapshot = runtime.snapshot(&document_id)?;
    for operation in operations {
        let base_revision = operation
            .pointer("/guard/baseRevision")
            .and_then(Value::as_u64)
            .unwrap_or(u64::MAX);
        let expected_hash = operation
            .pointer("/guard/expectedContentHash")
            .and_then(Value::as_str)
            .unwrap_or("");
        if base_revision != snapshot.revision || expected_hash != snapshot.content_hash {
            return Err(AppError::new(
                "REVISION_CONFLICT",
                "文档在提案生成后已被修改，请重新读取并生成提案。",
            ));
        }
    }
    let context = markdown::DocumentContext {
        document_id: snapshot.document_id.clone(),
        revision: snapshot.revision,
        text: snapshot.text.clone(),
        content_hash: snapshot.content_hash.clone(),
    };
    let mut edits = Vec::new();
    for operation in operations {
        edits.extend(markdown::plan_operation(operation, &context)?.edits);
    }
    markdown::assert_no_overlap(&edits)?;
    let after_text = apply_edits_to_text(&snapshot.text, &edits);
    Ok(TextBatch {
        document_id,
        operations: operations.to_vec(),
        edits,
        after_text,
        revision: snapshot.revision,
        content_hash: snapshot.content_hash,
    })
}

async fn apply_text_batch(
    runtime: &Runtime,
    app: &AppHandle,
    batch: &TextBatch,
    transaction: &mut Value,
) -> AppResult<crate::documents::DocumentSnapshot> {
    let snapshot = runtime.snapshot(&batch.document_id)?;
    let before_hash = snapshot.content_hash.clone();
    let after_hash = sha256_hex(batch.after_text.as_bytes());
    let first_op = batch
        .operations
        .first()
        .and_then(|operation| operation.get("operationId"))
        .and_then(Value::as_str)
        .unwrap_or("op");
    let backup = if snapshot.dirty || snapshot.abs_path_unavailable() {
        backup_text(&snapshot.text, first_op, &runtime.paths.recovery_dir)
    } else {
        let abs = runtime
            .documents
            .lock()
            .unwrap()
            .get_abs_path(&batch.document_id);
        backup_before(abs.as_deref(), first_op, &runtime.paths.recovery_dir)
    };

    let final_snapshot = if snapshot.attached {
        let edits: Vec<Value> = batch
            .edits
            .iter()
            .map(|edit| {
                json!({
                    "from": edit.from,
                    "to": edit.to,
                    "insert": edit.insert
                })
            })
            .collect();
        let reveal = batch.edits.first().map(|edit| {
            json!({
                "from": edit.from,
                "to": edit.from + utf16_len(&edit.insert)
            })
        });
        let response = runtime
            .bridge
            .apply(app, &batch.document_id, batch.revision, edits, reveal)
            .await?;
        let editor_text = response
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| batch.after_text.clone());
        runtime.apply_agent_text(app, &batch.document_id, &editor_text)?
    } else {
        // 后台会话：直接原子写盘并更新会话为已保存状态
        let updated = runtime.documents.lock().unwrap().update(
            &batch.document_id,
            &batch.after_text,
            batch.revision,
            &runtime.paths.sessions_dir,
        )?;
        let _ = updated;
        let saved = runtime.documents.lock().unwrap().save(
            &batch.document_id,
            true,
            &runtime.paths.sessions_dir,
        )?;
        if saved.result.status != "saved" {
            return Err(AppError::new(
                "SAVE_FAILED",
                saved
                    .result
                    .message
                    .unwrap_or_else(|| "保存修改后的文稿失败。".to_string()),
            ));
        }
        saved.result.snapshot
    };

    let last_op = batch
        .operations
        .last()
        .and_then(|operation| operation.get("operationId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    for operation in &batch.operations {
        let op_id = operation
            .get("operationId")
            .and_then(Value::as_str)
            .unwrap_or("");
        if let Some(index) = step_index(transaction, op_id) {
            set_step(
                transaction,
                index,
                json!({
                    "relativePath": final_snapshot.relative_path,
                    "documentId": batch.document_id,
                    "beforeHash": before_hash,
                    "afterHash": if op_id == last_op { Some(after_hash.clone()) } else { None },
                    "backupPath": backup
                }),
            );
        }
    }
    Ok(final_snapshot)
}

fn execute_create(
    runtime: &Runtime,
    app: &AppHandle,
    operation: &Value,
    transaction: &mut Value,
) -> AppResult<Value> {
    let workspace_id = operation
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let relative_path = operation
        .get("relativePath")
        .and_then(Value::as_str)
        .unwrap_or("");
    let content = operation
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("");
    let root_info = runtime
        .workspace
        .lock()
        .unwrap()
        .list_roots()
        .into_iter()
        .find(|item| item.workspace_id == workspace_id)
        .ok_or_else(|| AppError::new("OUT_OF_SCOPE", "目标工作目录已移除，无法创建文件。"))?;
    let created = runtime.workspace.lock().unwrap().create_file(
        relative_path,
        content,
        Some(workspace_id),
    )?;
    let abs = runtime
        .workspace
        .lock()
        .unwrap()
        .resolve_existing(&created, Some(workspace_id))?;
    let owner = crate::documents::WorkspaceOwner {
        workspace_id: root_info.workspace_id.clone(),
        relative_path: created.clone(),
    };
    let snapshot = runtime
        .documents
        .lock()
        .unwrap()
        .open_path(&abs, true, Some(owner))?;
    let snapshot_value = serde_json::to_value(&snapshot).unwrap_or(Value::Null);
    let _ = emit(app, EVENT_DOCUMENT_OPENED, snapshot_value);
    let op_id = operation
        .get("operationId")
        .and_then(Value::as_str)
        .unwrap_or("");
    if let Some(index) = step_index(transaction, op_id) {
        set_step(
            transaction,
            index,
            json!({
                "relativePath": created,
                "workspaceId": workspace_id,
                "documentId": snapshot.document_id,
                "afterHash": sha256_hex(content.as_bytes())
            }),
        );
    }
    Ok(operation_result(
        operation,
        "applied",
        &format!("已创建 {created}"),
        Some(&created),
        Some(&snapshot.document_id),
        Some(snapshot.revision),
    ))
}

fn execute_delete(
    runtime: &Runtime,
    app: &AppHandle,
    operation: &Value,
    transaction: &mut Value,
) -> AppResult<Value> {
    let document_id = operation
        .pointer("/guard/documentId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let snapshot = runtime.snapshot(&document_id)?;
    let base_revision = operation
        .pointer("/guard/baseRevision")
        .and_then(Value::as_u64)
        .unwrap_or(u64::MAX);
    let expected_hash = operation
        .pointer("/guard/expectedContentHash")
        .and_then(Value::as_str)
        .unwrap_or("");
    if snapshot.revision != base_revision || snapshot.content_hash != expected_hash {
        return Err(AppError::new(
            "REVISION_CONFLICT",
            "文档在删除前已被修改，请重新确认。",
        ));
    }
    let relative_path = snapshot
        .relative_path
        .clone()
        .ok_or_else(|| AppError::new("OUT_OF_SCOPE", "只能删除当前工作目录内的文档。"))?;
    let workspace_id = snapshot
        .workspace_id
        .clone()
        .ok_or_else(|| AppError::new("OUT_OF_SCOPE", "只能删除当前工作目录内的文档。"))?;
    let root_exists = runtime
        .workspace
        .lock()
        .unwrap()
        .list_roots()
        .iter()
        .any(|root| root.workspace_id == workspace_id);
    if !root_exists {
        return Err(AppError::new(
            "OUT_OF_SCOPE",
            "只能删除当前工作目录内的文档。",
        ));
    }
    let op_id = operation
        .get("operationId")
        .and_then(Value::as_str)
        .unwrap_or("");
    if snapshot.dirty {
        let saved = runtime.documents.lock().unwrap().save(
            &document_id,
            false,
            &runtime.paths.sessions_dir,
        )?;
        if saved.result.status != "saved" {
            return Err(AppError::new(
                "SAVE_FAILED",
                saved
                    .result
                    .message
                    .unwrap_or_else(|| "删除前保存失败，操作已中止。".to_string()),
            ));
        }
    }
    let abs = runtime
        .documents
        .lock()
        .unwrap()
        .get_abs_path(&document_id)
        .ok_or_else(|| AppError::new("SAVE_FAILED", "文档尚未保存，无法删除。"))?;
    let backup = backup_before(Some(&abs), op_id, &runtime.paths.recovery_dir);
    if backup.is_none() {
        return Err(AppError::new("SAVE_FAILED", "无法创建删除前的恢复副本。"));
    }
    runtime
        .workspace
        .lock()
        .unwrap()
        .remove(&relative_path, Some(&workspace_id))?;
    runtime
        .documents
        .lock()
        .unwrap()
        .close(&document_id, &runtime.paths.sessions_dir)?;
    let _ = app;
    if let Some(index) = step_index(transaction, op_id) {
        set_step(
            transaction,
            index,
            json!({
                "beforeHash": snapshot.content_hash,
                "backupPath": backup,
                "relativePath": relative_path,
                "workspaceId": workspace_id,
                "documentId": document_id
            }),
        );
    }
    Ok(operation_result(
        operation,
        "applied",
        &format!("已删除 {relative_path}（可在回收站或事务记录中恢复）"),
        Some(&relative_path),
        Some(&document_id),
        None,
    ))
}

/* --------------------------------- Restore -------------------------------- */

/// 比较并恢复事务：只有当前内容仍等于 afterHash 时才覆盖，避免抹掉用户新修改。
pub async fn restore(runtime: &Runtime, app: &AppHandle, transaction_id: &str) -> AppResult<Value> {
    let transaction = runtime
        .changes
        .lock()
        .unwrap()
        .transaction(transaction_id)?;
    let mut results: Vec<Value> = Vec::new();
    let mut handled_documents: Vec<String> = Vec::new();
    let mut conflict = false;
    let mut updated_txn = transaction.clone();
    let step_count = updated_txn
        .get("steps")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    for reverse_index in 0..step_count {
        let index = step_count - 1 - reverse_index;
        let step = updated_txn["steps"][index].clone();
        if step.get("status").and_then(Value::as_str) != Some("applied") {
            continue;
        }
        let kind = step.get("kind").and_then(Value::as_str).unwrap_or("");
        let op_id = step
            .get("operationId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let document_id = step
            .get("documentId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let relative_path = step
            .get("relativePath")
            .and_then(Value::as_str)
            .map(str::to_string);
        let workspace_id = step
            .get("workspaceId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let backup_path = step
            .get("backupPath")
            .and_then(Value::as_str)
            .map(str::to_string);
        let after_hash = step
            .get("afterHash")
            .and_then(Value::as_str)
            .map(str::to_string);
        let result_base = |status: &str, message: &str| -> Value {
            json!({
                "operationId": op_id,
                "kind": kind,
                "status": status,
                "message": message,
                "relativePath": relative_path,
                "documentId": document_id
            })
        };
        match kind {
            "create_document" => {
                let Some(relative) = relative_path.clone() else {
                    conflict = true;
                    results.push(result_base("failed", "缺少相对路径，无法撤销创建。"));
                    continue;
                };
                let resolved = runtime
                    .workspace
                    .lock()
                    .unwrap()
                    .resolve_existing(&relative, workspace_id.as_deref());
                let abs = match resolved {
                    Ok(abs) => abs,
                    Err(error) => {
                        conflict = true;
                        results.push(result_base("failed", &error.message));
                        continue;
                    }
                };
                let current = fs::read(&abs).unwrap_or_default();
                if let Some(expected) = &after_hash {
                    if &sha256_hex(&current) != expected {
                        conflict = true;
                        results.push(result_base("failed", "文件在创建后又被修改，未删除。"));
                        continue;
                    }
                }
                match runtime
                    .workspace
                    .lock()
                    .unwrap()
                    .remove(&relative, workspace_id.as_deref())
                {
                    Ok(_) => {
                        updated_txn["steps"][index]["status"] = json!("restored");
                        results.push(result_base("applied", &format!("已撤销创建 {relative}")));
                    }
                    Err(error) => {
                        conflict = true;
                        results.push(result_base("failed", &error.message));
                    }
                }
            }
            "delete_document" => {
                let Some(relative) = relative_path.clone() else {
                    conflict = true;
                    results.push(result_base("failed", "缺少恢复副本，无法恢复已删除文件。"));
                    continue;
                };
                let Some(backup) = backup_path.clone() else {
                    conflict = true;
                    results.push(result_base("failed", "缺少恢复副本，无法恢复已删除文件。"));
                    continue;
                };
                let root_info = match &workspace_id {
                    Some(id) => runtime
                        .workspace
                        .lock()
                        .unwrap()
                        .list_roots()
                        .into_iter()
                        .find(|item| &item.workspace_id == id),
                    None => runtime.workspace.lock().unwrap().get_current(),
                };
                let Some(owner) = root_info else {
                    conflict = true;
                    results.push(result_base("failed", "原工作目录已移除，无法恢复文件。"));
                    continue;
                };
                let target = PathBuf::from(&owner.root_path)
                    .join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
                if target.exists() {
                    conflict = true;
                    results.push(result_base("failed", "原位置已有同名文件，未覆盖。"));
                    continue;
                }
                if let Some(parent) = target.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                match fs::copy(&backup, &target) {
                    Ok(_) => {
                        updated_txn["steps"][index]["status"] = json!("restored");
                        results.push(result_base("applied", &format!("已恢复 {relative}")));
                    }
                    Err(error) => {
                        conflict = true;
                        results.push(result_base("failed", &format!("恢复文件失败：{error}")));
                    }
                }
            }
            _ => {
                let Some(doc_id) = document_id.clone() else {
                    conflict = true;
                    results.push(result_base("failed", "缺少恢复到原内容所需的信息。"));
                    continue;
                };
                if handled_documents.contains(&doc_id) {
                    updated_txn["steps"][index]["status"] = json!("restored");
                    continue;
                }
                let (Some(after_hash), Some(backup_path)) =
                    (after_hash.clone(), backup_path.clone())
                else {
                    continue;
                };
                let backup_text = match fs::read_to_string(&backup_path) {
                    Ok(text) => text,
                    Err(error) => {
                        conflict = true;
                        results.push(result_base("failed", &format!("读取恢复副本失败：{error}")));
                        continue;
                    }
                };
                let snapshot = runtime.snapshot(&doc_id)?;
                if sha256_hex(snapshot.text.as_bytes()) != after_hash {
                    conflict = true;
                    results.push(result_base("failed", "文档在修改后又被编辑，请手动处理。"));
                    continue;
                }
                let outcome: AppResult<()> = if snapshot.attached {
                    let edits = vec![json!({
                        "from": 0,
                        "to": utf16_len(&snapshot.text),
                        "insert": backup_text
                    })];
                    match runtime
                        .bridge
                        .apply(app, &doc_id, snapshot.revision, edits, None)
                        .await
                    {
                        Ok(response) => {
                            let text = response
                                .get("text")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                                .unwrap_or_else(|| backup_text.clone());
                            runtime.apply_agent_text(app, &doc_id, &text).map(|_| ())
                        }
                        Err(error) => Err(error),
                    }
                } else {
                    let abs = runtime.documents.lock().unwrap().get_abs_path(&doc_id);
                    match abs {
                        Some(abs) => {
                            let bytes =
                                to_disk_bytes(&backup_text, &snapshot.eol, snapshot.has_bom);
                            match atomic_write_file(&abs, &bytes) {
                                Ok(()) => {
                                    let updated = runtime.documents.lock().unwrap().update(
                                        &doc_id,
                                        &backup_text,
                                        snapshot.revision,
                                        &runtime.paths.sessions_dir,
                                    );
                                    match updated {
                                        Ok(_) => {
                                            let _ = runtime.documents.lock().unwrap().save(
                                                &doc_id,
                                                true,
                                                &runtime.paths.sessions_dir,
                                            );
                                            Ok(())
                                        }
                                        Err(error) => Err(error),
                                    }
                                }
                                Err(error) => Err(error),
                            }
                        }
                        None => Err(AppError::new("SAVE_FAILED", "未保存的文稿无法后台恢复。")),
                    }
                };
                match outcome {
                    Ok(()) => {
                        handled_documents.push(doc_id.clone());
                        updated_txn["steps"][index]["status"] = json!("restored");
                        let mut result = result_base(
                            "applied",
                            &format!("已恢复 {} 的修改前内容", snapshot.title),
                        );
                        if let Ok(latest) = runtime.snapshot(&doc_id) {
                            result["revision"] = json!(latest.revision);
                        }
                        results.push(result);
                    }
                    Err(error) => {
                        conflict = true;
                        results.push(result_base("failed", &error.message));
                    }
                }
            }
        }
    }
    updated_txn["status"] = json!(if conflict {
        "recovery_needed"
    } else {
        "restored"
    });
    save_transaction(runtime, &updated_txn);
    Ok(json!({
        "status": if conflict { "partially_restored" } else { "restored" },
        "results": results,
        "message": if conflict { "部分步骤因内容已变化未能恢复。" } else { "已恢复到修改前状态。" }
    }))
}

/// 读取 `afterHash` 时使用的辅助类型扩展：会话是否有可用磁盘路径。
trait SnapshotPaths {
    fn abs_path_unavailable(&self) -> bool;
}

impl SnapshotPaths for crate::documents::DocumentSnapshot {
    fn abs_path_unavailable(&self) -> bool {
        !self.exists_on_disk
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attachments::AttachmentService;
    use crate::bridge::EditorBridge;
    use crate::documents::DocumentService;
    use crate::providers::ProviderService;
    use crate::references::ReferenceService;
    use crate::secrets::SecretService;
    use crate::settings::SettingsStore;
    use crate::styles::StyleService;
    use crate::utils::new_id;
    use crate::workspace::WorkspaceService;
    use std::sync::{Arc, Mutex};

    fn temp_runtime() -> (Runtime, std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(new_id("moye-changes"));
        let paths = AppPaths::new(dir.clone(), None);
        paths.ensure_directories().unwrap();
        let secrets = Arc::new(SecretService::new(paths.clone()));
        let settings = Arc::new(Mutex::new(SettingsStore::new(paths.clone())));
        let workspace = Arc::new(Mutex::new(WorkspaceService::new(paths.clone())));
        let documents = Arc::new(Mutex::new(DocumentService::new()));
        let providers = Arc::new(Mutex::new(ProviderService::new(paths.clone())));
        let styles = Arc::new(Mutex::new(StyleService::new(paths.clone())));
        let attachments = Arc::new(Mutex::new(AttachmentService::new(paths.clone())));
        let references = Arc::new(Mutex::new(ReferenceService::new(paths.clone())));
        let changes = Arc::new(Mutex::new(ChangeService::new(paths.clone())));
        let bridge = Arc::new(EditorBridge::new());
        let runtime = Runtime {
            paths: paths.clone(),
            settings,
            workspace,
            documents,
            providers,
            secrets,
            styles,
            attachments,
            references,
            changes,
            bridge,
        };
        let file = dir.join("note.md");
        std::fs::write(&file, "# 标题\n\n第一段\n").unwrap();
        (runtime, file, paths.user_data)
    }

    #[test]
    fn proposal_review_builds_diff_and_respects_digest() {
        let (runtime, file, user_data) = temp_runtime();
        let snapshot = runtime
            .documents
            .lock()
            .unwrap()
            .open_path(&file, false, None)
            .unwrap();
        let raw = json!({
            "summary": "在末尾追加一行",
            "operations": [{
                "kind": "insert_markdown",
                "guard": {
                    "documentId": snapshot.document_id,
                    "baseRevision": snapshot.revision,
                    "expectedContentHash": snapshot.content_hash
                },
                "anchor": { "sectionId": "sec-0", "position": "section_end" },
                "markdown": "新增段落"
            }]
        });
        let record = runtime
            .changes
            .lock()
            .unwrap()
            .create_proposal_from_model(&runtime, "task-1", &raw, &[], None, None)
            .unwrap();
        let change_set_id = record["changeSetId"].as_str().unwrap().to_string();
        assert_eq!(record["risk"], "low");
        let review = runtime
            .changes
            .lock()
            .unwrap()
            .review(&runtime, &change_set_id)
            .unwrap();
        let files = review["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0]["additions"].as_u64().unwrap() >= 1);
        assert_eq!(review["autoApplicable"], true);
        assert!(
            review["changeSet"]["proposalDigest"]
                .as_str()
                .unwrap()
                .len()
                >= 8
        );
        // 拒绝后不再处于待审阅状态
        runtime
            .changes
            .lock()
            .unwrap()
            .reject(&change_set_id)
            .unwrap();
        let rejected = runtime.changes.lock().unwrap().get(&change_set_id).unwrap();
        assert_eq!(rejected["status"], "rejected");
        let _ = std::fs::remove_dir_all(user_data);
    }

    #[test]
    fn create_document_proposal_review_shows_added_content() {
        let (runtime, _file, user_data) = temp_runtime();
        let raw = json!({
            "summary": "新建计划文档",
            "operations": [{
                "kind": "create_document",
                "workspaceId": "workspace_demo",
                "relativePath": "notes/plan.md",
                "content": "# 计划\n\n- 第一步\n- 第二步\n",
                "ifExists": "fail"
            }]
        });
        let record = runtime
            .changes
            .lock()
            .unwrap()
            .create_proposal_from_model(&runtime, "task-create", &raw, &[], None, None)
            .unwrap();
        assert_eq!(record["risk"], "high");
        let change_set_id = record["changeSetId"].as_str().unwrap().to_string();
        let review = runtime
            .changes
            .lock()
            .unwrap()
            .review(&runtime, &change_set_id)
            .unwrap();
        let files = review["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["kind"], "create_document");
        assert_eq!(files[0]["relativePath"], "notes/plan.md");
        assert!(files[0]["additions"].as_u64().unwrap() >= 3);
        assert_eq!(files[0]["markdownPreview"], "# 计划\n\n- 第一步\n- 第二步\n");
        let _ = std::fs::remove_dir_all(user_data);
    }

    #[test]
    fn invalid_proposal_is_rejected_before_freeze() {
        let (runtime, _file, user_data) = temp_runtime();
        let raw = json!({ "summary": "", "operations": [] });
        let error = runtime
            .changes
            .lock()
            .unwrap()
            .create_proposal_from_model(&runtime, "task-2", &raw, &[], None, None)
            .unwrap_err();
        assert_eq!(error.code, "INVALID_PROPOSAL");
        let bad_kind = json!({
            "summary": "x",
            "operations": [{ "kind": "drop_database" }]
        });
        let error = runtime
            .changes
            .lock()
            .unwrap()
            .create_proposal_from_model(&runtime, "task-3", &bad_kind, &[], None, None)
            .unwrap_err();
        assert_eq!(error.code, "INVALID_PROPOSAL");
        let _ = std::fs::remove_dir_all(user_data);
    }
}
