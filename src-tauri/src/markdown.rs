//! Markdown 结构解析、UTF-16 偏移工具、表格渲染与变更规划。
//!
//! 与渲染端共享同一套偏移语义：所有区间（选区、章节范围、提案编辑）均以
//! UTF-16 代码单元计，Rust 内部按 UTF-8 保存，统一经本模块换算。
//! 纯逻辑模块，可独立单测。

use crate::error::{AppError, AppResult};
use serde::Serialize;
use serde_json::{json, Value};
use similar::{ChangeTag, TextDiff};
use std::sync::OnceLock;

/* --------------------------- UTF-16 offset utils ------------------------- */

/// UTF-16 代码单元长度（等价于 JS `string.length`）。
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// 把 UTF-16 偏移换算为 UTF-8 字节位置；越界时收敛到字符串末尾。
pub fn byte_of_utf16(text: &str, index: usize) -> usize {
    let mut units = 0usize;
    for (byte, ch) in text.char_indices() {
        if units >= index {
            return byte;
        }
        units += ch.len_utf16();
    }
    text.len()
}

/// 按 UTF-16 区间切片；越界自动收敛。
pub fn slice_utf16(text: &str, from: usize, to: usize) -> String {
    let start = byte_of_utf16(text, from);
    let end = byte_of_utf16(text, to.max(from));
    text.get(start..end).unwrap_or_default().to_string()
}

/* ------------------------------ Line helpers ----------------------------- */

struct LineInfo<'a> {
    text: &'a str,
    start_u16: usize,
    next_u16: usize,
}

fn split_lines(text: &str) -> Vec<LineInfo<'_>> {
    let mut lines = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut u16_cursor = 0usize;
    loop {
        let nl = text[start..].find('\n').map(|offset| start + offset);
        let raw_end = nl.unwrap_or(text.len());
        let end = if raw_end > start && bytes[raw_end - 1] == b'\r' {
            raw_end - 1
        } else {
            raw_end
        };
        let line_text = &text[start..end];
        let units = utf16_len(line_text);
        let next_byte = nl.map(|idx| idx + 1).unwrap_or(text.len());
        let _ = next_byte;
        let next_u16 = u16_cursor + units + if nl.is_some() { 1 } else { 0 };
        lines.push(LineInfo {
            text: line_text,
            start_u16: u16_cursor,
            next_u16,
        });
        if nl.is_none() {
            break;
        }
        start = raw_end + 1;
        u16_cursor = next_u16;
    }
    lines
}

/* ------------------------------- Outline -------------------------------- */

/// 章节引用：与前端 `SectionRef` 字段一致。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionRef {
    pub section_id: String,
    pub level: usize,
    pub title: String,
    pub heading_path: Vec<String>,
    pub ordinal_at_level: usize,
    pub heading_start: usize,
    pub heading_end: usize,
    pub section_end: usize,
}

struct RawHeading {
    level: usize,
    title: String,
    start: usize,
    end: usize,
}

fn re_atx() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^ {0,3}(#{1,6})(?:[ \t]+(.*?))?[ \t]*$").unwrap())
}

fn re_setext() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^ {0,3}(=+|-+)[ \t]*$").unwrap())
}

fn re_fence() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^ {0,3}(`{3,}|~{3,})(.*)$").unwrap())
}

fn re_front_matter() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^(---|\.\.\.)[ \t]*$").unwrap())
}

fn re_list_or_table() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^ {0,3}([-*+>|]|\d+[.)])\s").unwrap())
}

fn re_thematic_break() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^ {0,3}([-*_])(?:[ \t]*\1){2,}[ \t]*$").unwrap())
}

fn re_heading_closer() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"[ \t]+#+[ \t]*$").unwrap())
}

fn scan_headings(text: &str) -> Vec<RawHeading> {
    let lines = split_lines(text);
    let mut headings: Vec<RawHeading> = Vec::new();
    // 围栏代码块类型：字符与长度
    let mut fence: Option<(char, usize)> = None;
    let mut in_front_matter = false;

    for (i, line) in lines.iter().enumerate() {
        let value = line.text;
        if i == 0 && value.trim_start_matches('\u{feff}').trim() == "---" {
            in_front_matter = true;
            continue;
        }
        if in_front_matter {
            if re_front_matter().is_match(value.trim()) {
                in_front_matter = false;
            }
            continue;
        }
        if let Some((char, length)) = fence {
            if let Some(caps) = re_fence().captures(value) {
                let marker = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                let tail = caps.get(2).map(|m| m.as_str()).unwrap_or("");
                if marker.starts_with(char)
                    && marker.chars().count() >= length
                    && tail.trim().is_empty()
                {
                    fence = None;
                }
            }
            continue;
        }
        if let Some(caps) = re_fence().captures(value) {
            let marker = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            if let Some(first) = marker.chars().next() {
                fence = Some((first, marker.len()));
            }
            continue;
        }
        if value.trim().is_empty() {
            continue;
        }
        if let Some(caps) = re_atx().captures(value) {
            let hashes = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            let raw_title = caps.get(2).map(|m| m.as_str()).unwrap_or("");
            let stripped = re_heading_closer().replace(raw_title, "");
            let title = stripped.trim();
            headings.push(RawHeading {
                level: hashes.len(),
                title: if title.is_empty() {
                    "未命名标题".to_string()
                } else {
                    title.to_string()
                },
                start: line.start_u16,
                end: line.next_u16,
            });
            continue;
        }
        // Setext 标题：当前行为正文，下一行是 === 或 ---
        if let Some(next) = lines.get(i + 1) {
            if re_setext().is_match(next.text) && !value.starts_with("    ") {
                let is_list_or_table =
                    re_list_or_table().is_match(value) || value.trim_start().starts_with('|');
                let is_thematic = re_thematic_break().is_match(value);
                if !is_list_or_table && !is_thematic {
                    let level = if next.text.trim_start().starts_with('=') {
                        1
                    } else {
                        2
                    };
                    headings.push(RawHeading {
                        level,
                        title: value.trim().to_string(),
                        start: line.start_u16,
                        end: next.next_u16,
                    });
                }
            }
        }
    }
    headings
}

/// 解析全部章节范围；`sectionEnd` 为下一个同级或更高级标题之前。
pub fn parse_sections(text: &str) -> Vec<SectionRef> {
    let headings = scan_headings(text);
    let total = utf16_len(text);
    let mut counters = [0usize; 6];
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut result = Vec::with_capacity(headings.len());

    for (index, heading) in headings.iter().enumerate() {
        counters[heading.level - 1] += 1;
        for counter in counters.iter_mut().skip(heading.level) {
            *counter = 0;
        }
        while let Some((level, _)) = stack.last() {
            if *level >= heading.level {
                stack.pop();
            } else {
                break;
            }
        }
        stack.push((heading.level, heading.title.clone()));

        let mut section_end = total;
        for next in headings.iter().skip(index + 1) {
            if next.level <= heading.level {
                section_end = next.start;
                break;
            }
        }
        result.push(SectionRef {
            section_id: format!("sec-{index}"),
            level: heading.level,
            title: heading.title.clone(),
            heading_path: stack.iter().map(|(_, title)| title.clone()).collect(),
            ordinal_at_level: counters[heading.level - 1],
            heading_start: heading.start,
            heading_end: heading.end,
            section_end,
        });
    }
    result
}

/// 目录面板/工具返回的大纲节点。
pub fn parse_outline(text: &str) -> Value {
    Value::Array(
        parse_sections(text)
            .into_iter()
            .map(|section| {
                json!({
                    "sectionId": section.section_id,
                    "level": section.level,
                    "title": section.title,
                    "headingPath": section.heading_path,
                    "ordinalAtLevel": section.ordinal_at_level,
                    "from": section.heading_start,
                    "to": section.heading_end
                })
            })
            .collect(),
    )
}

/// 中英混排文本统计。
pub fn count_text(text: &str) -> Value {
    let cjk = text
        .chars()
        .filter(|ch| {
            matches!(*ch as u32, 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0x3040..=0x30ff)
        })
        .count();
    let latin = text
        .split(|ch: char| !(ch.is_ascii_alphanumeric()))
        .filter(|word| !word.is_empty())
        .count();
    let characters = text.chars().filter(|ch| !ch.is_whitespace()).count();
    let paragraphs = text
        .split("\n\n")
        .map(str::trim)
        .filter(|item| {
            !item.is_empty()
                && !item.starts_with('#')
                && !item.starts_with("```")
                && !item.starts_with("~~~")
                && !item.starts_with('|')
        })
        .count();
    let reading_minutes = ((cjk as f64 / 300.0) + (latin as f64 / 200.0))
        .round()
        .max(1.0) as usize;
    json!({
        "words": cjk + latin,
        "characters": characters,
        "cjkCharacters": cjk,
        "paragraphs": paragraphs,
        "readingMinutes": reading_minutes
    })
}

/* ------------------------------- Tables --------------------------------- */

fn cell_text(cell: &Value) -> String {
    cell.get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

fn cell_status(cell: &Value) -> &str {
    cell.get("status").and_then(Value::as_str).unwrap_or("")
}

/// GFM 单元格转义：竖线与换行。
pub fn escape_cell(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let normalized = normalized.trim();
    if normalized.is_empty() {
        return String::new();
    }
    let compact = |line: &str| -> String {
        let pieces: Vec<String> = line
            .split_whitespace()
            .map(|word| word.replace('|', "\\|"))
            .collect();
        pieces.join(" ")
    };
    normalized
        .split('\n')
        .map(compact)
        .collect::<Vec<_>>()
        .join("<br>")
}

fn render_cell(cell: &Value) -> String {
    let escaped = escape_cell(&cell_text(cell));
    if !escaped.is_empty() {
        return escaped;
    }
    if cell_status(cell) == "uncertain" {
        "待核对".to_string()
    } else {
        String::new()
    }
}

/// 校验表格载荷形状：`totalRows` 含表头、不含分隔行。
pub fn assert_valid_table(table: &Value) -> AppResult<()> {
    let column_count = table
        .get("columnCount")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let total_rows = table.get("totalRows").and_then(Value::as_u64).unwrap_or(0) as usize;
    let header = table.get("header").and_then(Value::as_array);
    let rows = table.get("rows").and_then(Value::as_array);
    if column_count < 1 {
        return Err(AppError::new("INVALID_PROPOSAL", "表格列数必须为正整数。"));
    }
    if total_rows < 1 {
        return Err(AppError::new(
            "INVALID_PROPOSAL",
            "表格总行数必须为正整数（含表头）。",
        ));
    }
    let rows = rows.ok_or_else(|| AppError::new("INVALID_PROPOSAL", "表格缺少数据行。"))?;
    let header = header.ok_or_else(|| AppError::new("INVALID_PROPOSAL", "表格缺少表头。"))?;
    if total_rows != rows.len() + 1 {
        return Err(AppError::new(
            "INVALID_PROPOSAL",
            format!(
                "表格总行数 {total_rows} 与数据行数 {} 不一致（总行数含表头）。",
                rows.len()
            ),
        ));
    }
    if header.len() != column_count {
        return Err(AppError::new(
            "INVALID_PROPOSAL",
            format!(
                "表头列数为 {}，与声明的 {column_count} 列不一致。",
                header.len()
            ),
        ));
    }
    for (index, row) in rows.iter().enumerate() {
        let len = row.as_array().map(Vec::len).unwrap_or(0);
        if len != column_count {
            return Err(AppError::new(
                "INVALID_PROPOSAL",
                format!(
                    "第 {} 行数据列数为 {len}，与声明的 {column_count} 列不一致。",
                    index + 1
                ),
            ));
        }
    }
    Ok(())
}

/// 生成标准 GFM 表格文本（不带首尾空行）。
pub fn render_table(table: &Value) -> AppResult<String> {
    assert_valid_table(table)?;
    let column_count = table
        .get("columnCount")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let header = table
        .get("header")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(render_cell)
        .collect::<Vec<_>>();
    let rows = table
        .get("rows")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let divider = vec!["---"; column_count].join(" | ");
    let mut lines = vec![
        format!("| {} |", header.join(" | ")),
        format!("| {divider} |"),
    ];
    for row in rows {
        let cells = row
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(render_cell)
            .collect::<Vec<_>>();
        lines.push(format!("| {} |", cells.join(" | ")));
    }
    Ok(lines.join("\n"))
}

/// 统计待核对单元格数量。
pub fn count_uncertain_cells(table: &Value) -> usize {
    let mut cells: Vec<Value> = Vec::new();
    if let Some(header) = table.get("header").and_then(Value::as_array) {
        cells.extend(header.iter().cloned());
    }
    if let Some(rows) = table.get("rows").and_then(Value::as_array) {
        for row in rows {
            if let Some(list) = row.as_array() {
                cells.extend(list.iter().cloned());
            }
        }
    }
    cells
        .iter()
        .filter(|cell| {
            let status = cell_status(cell);
            status == "uncertain" || (cell_text(cell).is_empty() && status != "empty")
        })
        .count()
}

/* ------------------------------ Change planning -------------------------- */

/// 文档规划上下文：当前正文与版本基线。
pub struct DocumentContext {
    pub document_id: String,
    pub revision: u64,
    pub text: String,
    pub content_hash: String,
}

/// 以 UTF-16 区间表示的具体文本编辑。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextEdit {
    pub from: usize,
    pub to: usize,
    pub insert: String,
}

/// 规划后的单个操作；除编辑与问题外的描述字段供审阅扩展与诊断使用。
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct PlannedOperation {
    pub operation_id: String,
    pub kind: String,
    pub edits: Vec<TextEdit>,
    pub target_label: String,
    pub inserted_markdown: String,
    pub issues: Vec<Value>,
}

/// 校验提案操作中的版本保护字段。
fn assert_guard(operation: &Value, context: &DocumentContext) -> AppResult<()> {
    let Some(guard) = operation.get("guard") else {
        return Ok(());
    };
    let document_id = guard
        .get("documentId")
        .and_then(Value::as_str)
        .unwrap_or("");
    if document_id != context.document_id {
        return Err(AppError::new(
            "INVALID_PROPOSAL",
            "提案目标文档与读取的快照不一致。",
        ));
    }
    let base_revision = guard
        .get("baseRevision")
        .and_then(Value::as_u64)
        .unwrap_or(u64::MAX);
    let expected_hash = guard
        .get("expectedContentHash")
        .and_then(Value::as_str)
        .unwrap_or("");
    if base_revision != context.revision || expected_hash != context.content_hash {
        return Err(AppError::new(
            "REVISION_CONFLICT",
            "文档在提案生成后已被修改，请重新读取并生成提案。",
        ));
    }
    Ok(())
}

/// 计算插入文本，保证前后空行符合 Markdown 段落分隔。
fn build_insertion(text: &str, offset: usize, block: &str) -> AppResult<String> {
    let body = block.trim_matches('\n');
    if body.is_empty() {
        return Err(AppError::new("INVALID_PROPOSAL", "插入内容为空。"));
    }
    let before = slice_utf16(text, 0, offset);
    let after = slice_utf16(text, offset, utf16_len(text));
    let lead = if before.is_empty() {
        ""
    } else if before.ends_with("\n\n") {
        ""
    } else if before.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    let trail = if after.is_empty() {
        "\n"
    } else if after.starts_with("\n\n") {
        ""
    } else if after.starts_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    Ok(format!("{lead}{body}{trail}"))
}

fn describe_anchor(text: &str, anchor: &Value) -> String {
    let position = anchor.get("position").and_then(Value::as_str).unwrap_or("");
    if position == "document_end" {
        return "文档末尾".to_string();
    }
    let section_id = anchor
        .get("sectionId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let sections = parse_sections(text);
    let section = sections
        .into_iter()
        .find(|item| item.section_id == section_id);
    let path = section
        .map(|item| item.heading_path.join(" › "))
        .unwrap_or_else(|| "未知章节".to_string());
    format!(
        "{path} · {}",
        if position == "after_heading" {
            "标题后"
        } else {
            "章节末尾"
        }
    )
}

fn resolve_anchor_offset(text: &str, anchor: &Value) -> AppResult<usize> {
    let position = anchor.get("position").and_then(Value::as_str).unwrap_or("");
    let section_id = anchor.get("sectionId").and_then(Value::as_str);
    if position == "document_end" && (section_id.is_none() || section_id == Some("")) {
        return Ok(utf16_len(text));
    }
    let sections = parse_sections(text);
    let section = sections
        .into_iter()
        .find(|item| item.section_id == section_id.unwrap_or(""))
        .ok_or_else(|| {
            AppError::new(
                "TARGET_AMBIGUOUS",
                "目标章节不存在或已变化，请重新读取文档目录。",
            )
        })?;
    if position == "after_heading" {
        Ok(section.heading_end)
    } else {
        Ok(section.section_end)
    }
}

/// 规划单个文档操作：章节定位、插入空行与替换区间断言。
pub fn plan_operation(operation: &Value, context: &DocumentContext) -> AppResult<PlannedOperation> {
    let kind = operation.get("kind").and_then(Value::as_str).unwrap_or("");
    let operation_id = operation
        .get("operationId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if matches!(kind, "create_document" | "delete_document") {
        return Ok(PlannedOperation {
            operation_id,
            kind: kind.to_string(),
            edits: Vec::new(),
            target_label: if kind == "create_document" {
                "新建文档".to_string()
            } else {
                "删除文档".to_string()
            },
            inserted_markdown: String::new(),
            issues: Vec::new(),
        });
    }
    assert_guard(operation, context)?;
    let mut issues = Vec::new();
    match kind {
        "insert_table" => {
            let anchor = operation.get("anchor").cloned().unwrap_or(Value::Null);
            let offset = resolve_anchor_offset(&context.text, &anchor)?;
            let table = operation.get("table").cloned().unwrap_or(Value::Null);
            let rendered = render_table(&table)?;
            let uncertain = count_uncertain_cells(&table);
            if uncertain > 0 {
                issues.push(json!({
                    "operationId": operation_id,
                    "code": "IMAGE_UNCERTAIN",
                    "message": format!("表格中有 {uncertain} 个单元格标记为「待核对」，应用后请人工确认。"),
                    "severity": "warning"
                }));
            }
            let block = match operation.get("caption").and_then(Value::as_str) {
                Some(caption) if !caption.trim().is_empty() => {
                    format!("{}\n\n{rendered}", caption.trim())
                }
                _ => rendered.clone(),
            };
            let insert = build_insertion(&context.text, offset, &block)?;
            Ok(PlannedOperation {
                operation_id,
                kind: kind.to_string(),
                edits: vec![TextEdit {
                    from: offset,
                    to: offset,
                    insert,
                }],
                target_label: describe_anchor(&context.text, &anchor),
                inserted_markdown: block,
                issues,
            })
        }
        "insert_markdown" => {
            let anchor = operation.get("anchor").cloned().unwrap_or(Value::Null);
            let offset = resolve_anchor_offset(&context.text, &anchor)?;
            let markdown = operation
                .get("markdown")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let insert = build_insertion(&context.text, offset, &markdown)?;
            Ok(PlannedOperation {
                operation_id,
                kind: kind.to_string(),
                edits: vec![TextEdit {
                    from: offset,
                    to: offset,
                    insert,
                }],
                target_label: describe_anchor(&context.text, &anchor),
                inserted_markdown: markdown,
                issues,
            })
        }
        "replace_range" => {
            let from = operation.get("from").and_then(Value::as_u64).unwrap_or(0) as usize;
            let to = operation.get("to").and_then(Value::as_u64).unwrap_or(0) as usize;
            let expected_old = operation
                .get("expectedOldText")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let new_text = operation
                .get("newText")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if from > to || to > utf16_len(&context.text) {
                return Err(AppError::new("INVALID_PROPOSAL", "替换范围超出文档边界。"));
            }
            let actual = slice_utf16(&context.text, from, to);
            if actual != expected_old {
                return Err(AppError::new(
                    "REVISION_CONFLICT",
                    "待替换的原文与当前文档不一致，提案已失效。",
                ));
            }
            if new_text.is_empty() && expected_old.is_empty() {
                return Err(AppError::new("INVALID_PROPOSAL", "替换操作没有实际变化。"));
            }
            Ok(PlannedOperation {
                operation_id,
                kind: kind.to_string(),
                edits: vec![TextEdit {
                    from,
                    to,
                    insert: new_text.clone(),
                }],
                target_label: format!("位置 {from}–{to}"),
                inserted_markdown: new_text,
                issues,
            })
        }
        _ => Err(AppError::new(
            "INVALID_PROPOSAL",
            format!("未知的变更操作类型：{kind}"),
        )),
    }
}

/// 同一文档内的编辑不得重叠或共用同一插入点。
pub fn assert_no_overlap(edits: &[TextEdit]) -> AppResult<()> {
    let mut sorted = edits.to_vec();
    sorted.sort_by(|a, b| a.from.cmp(&b.from).then(a.to.cmp(&b.to)));
    for pair in sorted.windows(2) {
        let prev = &pair[0];
        let curr = &pair[1];
        if curr.from < prev.to || (curr.from == prev.from && curr.to == prev.to) {
            return Err(AppError::new(
                "INVALID_PROPOSAL",
                "提案中的多个操作范围重叠，请拆分为独立提案。",
            ));
        }
    }
    Ok(())
}

/// 评估提案风险等级。
pub fn assess_risk(operations: &[Value]) -> &'static str {
    let structural = operations.iter().any(|op| {
        matches!(
            op.get("kind").and_then(Value::as_str),
            Some("create_document") | Some("delete_document")
        )
    });
    let mut document_ids = std::collections::HashSet::new();
    for op in operations {
        if let Some(id) = op.pointer("/guard/documentId").and_then(Value::as_str) {
            document_ids.insert(id.to_string());
        }
    }
    if structural || document_ids.len() > 1 {
        "high"
    } else {
        "low"
    }
}

/// 把一组区间编辑应用到文本（UTF-16 偏移，自动从后往前应用）。
pub fn apply_edits_to_text(text: &str, edits: &[TextEdit]) -> String {
    let mut ordered = edits.to_vec();
    ordered.sort_by(|a, b| b.from.cmp(&a.from).then(b.to.cmp(&a.to)));
    let mut current = text.to_string();
    for edit in ordered {
        let from_byte = byte_of_utf16(&current, edit.from);
        let to_byte = byte_of_utf16(&current, edit.to);
        if from_byte <= to_byte && to_byte <= current.len() {
            current.replace_range(from_byte..to_byte, &edit.insert);
        }
    }
    current
}

/* --------------------------------- Diff ---------------------------------- */

/// 审阅差异：一条行级记录。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
    pub old_no: Option<usize>,
    pub new_no: Option<usize>,
}

/// 行级差异，截断到 `max_lines` 并保留变更上下文。
pub fn build_diff(before: &str, after: &str, max_lines: usize) -> Vec<DiffLine> {
    let mut lines: Vec<DiffLine> = Vec::new();
    let diff = TextDiff::from_lines(before, after);
    let mut old_no = 1usize;
    let mut new_no = 1usize;
    for change in diff.iter_all_changes() {
        let raw = change.value();
        let content = raw.strip_suffix('\n').unwrap_or(raw);
        let content = content.strip_suffix('\r').unwrap_or(content);
        match change.tag() {
            ChangeTag::Insert => {
                lines.push(DiffLine {
                    kind: "add".to_string(),
                    text: content.to_string(),
                    old_no: None,
                    new_no: Some(new_no),
                });
                new_no += 1;
            }
            ChangeTag::Delete => {
                lines.push(DiffLine {
                    kind: "del".to_string(),
                    text: content.to_string(),
                    old_no: Some(old_no),
                    new_no: None,
                });
                old_no += 1;
            }
            ChangeTag::Equal => {
                lines.push(DiffLine {
                    kind: "context".to_string(),
                    text: content.to_string(),
                    old_no: Some(old_no),
                    new_no: Some(new_no),
                });
                old_no += 1;
                new_no += 1;
            }
        }
    }
    if lines.len() > max_lines {
        trim_diff(&lines, max_lines)
    } else {
        lines
    }
}

fn trim_diff(lines: &[DiffLine], max_lines: usize) -> Vec<DiffLine> {
    let mut keep = std::collections::BTreeSet::new();
    for (index, line) in lines.iter().enumerate() {
        if line.kind == "context" {
            continue;
        }
        for offset in -3isize..=3 {
            let target = index as isize + offset;
            if target >= 0 && (target as usize) < lines.len() {
                keep.insert(target as usize);
            }
        }
    }
    let mut result: Vec<DiffLine> = Vec::new();
    let mut last: isize = -2;
    for index in keep {
        if index as isize - last > 1 {
            result.push(DiffLine {
                kind: "context".to_string(),
                text: "⋯".to_string(),
                old_no: None,
                new_no: None,
            });
        }
        result.push(lines[index].clone());
        last = index as isize;
        if result.len() >= max_lines {
            break;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_offsets_handle_surrogate_pairs() {
        let text = "a😀b";
        assert_eq!(utf16_len(text), 4);
        assert_eq!(slice_utf16(text, 1, 3), "😀");
        assert_eq!(byte_of_utf16(text, 3), 5);
    }

    #[test]
    fn outline_and_anchor_resolution() {
        let text = "# 标题一\n正文\n## 小节\n内容\n# 标题二\n尾\n";
        let sections = parse_sections(text);
        assert_eq!(sections.len(), 3);
        assert_eq!(sections[0].section_end, sections[2].heading_start);
        let anchor = json!({"sectionId": sections[1].section_id, "position": "after_heading"});
        let offset = resolve_anchor_offset(text, &anchor).unwrap();
        assert_eq!(slice_utf16(text, offset, offset + 2), "内容");
    }

    #[test]
    fn table_validation_and_render() {
        let table = json!({
            "columnCount": 2, "totalRows": 2,
            "header": [{"text": "列A", "status": "recognized"}, {"text": "列B", "status": "recognized"}],
            "rows": [[{"text": "1", "status": "recognized"}, {"text": "", "status": "uncertain"}]]
        });
        let rendered = render_table(&table).unwrap();
        assert!(rendered.contains("| 列A | 列B |"));
        assert!(rendered.contains("| 1 | 待核对 |"));
        assert_eq!(count_uncertain_cells(&table), 1);
    }

    #[test]
    fn plan_insert_and_replace_roundtrip() {
        let text = "# 标题\n\n第一段\n".to_string();
        let context = DocumentContext {
            document_id: "doc".into(),
            revision: 1,
            content_hash: "hash".into(),
            text: text.clone(),
        };
        let op = json!({
            "kind": "insert_markdown", "operationId": "op_1",
            "guard": {"documentId": "doc", "baseRevision": 1, "expectedContentHash": "hash"},
            "anchor": {"sectionId": "sec-0", "position": "document_end"},
            "markdown": "新增内容"
        });
        let planned = plan_operation(&op, &context).unwrap();
        let after = apply_edits_to_text(&context.text, &planned.edits);
        assert!(after.trim_end().ends_with("新增内容"));
        let diff = build_diff(&text, &after, 600);
        assert!(diff.iter().any(|line| line.kind == "add"));
    }
}
