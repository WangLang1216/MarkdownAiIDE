//! 文稿主题服务：内置三款排版主题；导入 Typora CSS 的完整隔离流程在分支中逐步补齐。
//!
//! 当前实现返回内置主题并读取本地已导入主题的元数据与 CSS，未知主题返回明确错误。

use crate::error::{AppError, AppResult};
use crate::paths::AppPaths;
use crate::settings::SettingsStore;
use crate::utils::{atomic_write_file, new_id, now_millis};
use serde_json::{json, Value};
use std::fs;

pub fn builtin_themes() -> Value {
    json!([
        {
            "themeId": "default",
            "name": "小彭友 · 默认",
            "kind": "builtin",
            "builtinFont": "sans",
            "cssScopeId": null,
            "report": null,
            "createdAt": 0
        },
        {
            "themeId": "serif",
            "name": "纸感 · 衬线",
            "kind": "builtin",
            "builtinFont": "serif",
            "cssScopeId": null,
            "report": null,
            "createdAt": 0
        },
        {
            "themeId": "minimal",
            "name": "极简 · 留白",
            "kind": "builtin",
            "builtinFont": "sans",
            "cssScopeId": null,
            "report": null,
            "createdAt": 0
        }
    ])
}

/// 管理主题列表、激活与 CSS 读取。
pub struct ThemeService {
    paths: AppPaths,
}

impl ThemeService {
    pub fn new(paths: AppPaths) -> Self {
        Self { paths }
    }

    fn imported_themes(&self) -> Vec<Value> {
        let mut list = Vec::new();
        let Ok(entries) = fs::read_dir(&self.paths.themes_dir) else {
            return list;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("theme_") {
                continue;
            }
            let Ok(raw) = fs::read_to_string(entry.path().join("meta.json")) else {
                continue;
            };
            let Ok(mut meta) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            if let Some(object) = meta.as_object_mut() {
                object.remove("sourceName");
                object.remove("previewScope");
            }
            list.push(meta);
        }
        list
    }

    pub fn list(&self) -> Value {
        let mut themes = builtin_themes().as_array().cloned().unwrap_or_default();
        themes.extend(self.imported_themes());
        Value::Array(themes)
    }

    pub fn activate(&self, theme_id: &str, settings: &mut SettingsStore) -> AppResult<Value> {
        let exists = self
            .list()
            .as_array()
            .map(|themes| {
                themes
                    .iter()
                    .any(|theme| theme.get("themeId").and_then(Value::as_str) == Some(theme_id))
            })
            .unwrap_or(false);
        if !exists {
            return Err(AppError::new("THEME_INVALID", "主题不存在。"));
        }
        settings.update(&json!({ "typography": { "docThemeId": theme_id } }))?;
        Ok(self.list())
    }

    pub fn remove(&self, theme_id: &str, settings: &mut SettingsStore) -> AppResult<Value> {
        if theme_id == "default" || theme_id == "serif" || theme_id == "minimal" {
            return Err(AppError::new("THEME_INVALID", "内置主题不能删除。"));
        }
        let dir = self.paths.themes_dir.join(theme_id);
        if dir.exists() {
            fs::remove_dir_all(dir)?;
        }
        settings.update(&json!({ "typography": { "docThemeId": "default" } }))?;
        Ok(self.list())
    }

    /// 导入 Typora CSS 主题：内联本地资源、隔离选择器并生成兼容性报告。
    pub fn import_css(&self, css_path: &std::path::Path) -> AppResult<Value> {
        let meta = fs::metadata(css_path)
            .map_err(|_| AppError::new("THEME_INVALID", "主题文件不存在。"))?;
        if !meta.is_file() {
            return Err(AppError::new("THEME_INVALID", "主题文件不存在。"));
        }
        if meta.len() > 1_572_864 {
            return Err(AppError::new("THEME_INVALID", "主题 CSS 超过 1.5MB 限制。"));
        }
        let raw = fs::read_to_string(css_path).map_err(|error| {
            AppError::new("THEME_INVALID", "读取主题文件失败。").with_details(error.to_string())
        })?;
        if raw.trim().is_empty() {
            return Err(AppError::new("THEME_INVALID", "主题文件为空。"));
        }
        let theme_id = new_id("theme");
        let scope_id = format!("doc-{theme_id}");
        let theme_dir = self.paths.themes_dir.join(&theme_id);
        let asset_dir = theme_dir.join("assets");
        fs::create_dir_all(&asset_dir)?;

        let source_dir = css_path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_default();
        let (inlined, imported_assets, remote_blocked, mut warnings) =
            inline_theme_assets(&raw, &source_dir, &theme_dir, &asset_dir)?;
        let (scoped, rule_count) = scope_css(&inlined, &scope_id);
        if scoped.trim().is_empty() {
            let _ = fs::remove_dir_all(&theme_dir);
            return Err(AppError::new("THEME_INVALID", "主题中没有可用的样式规则。"));
        }
        let (a_level, b_level, missing) = coverage_report(&raw);
        let report = json!({
            "ruleCount": rule_count,
            "aLevelCovered": a_level,
            "bLevelCovered": b_level,
            "missingALevel": missing,
            "remoteAssetsBlocked": remote_blocked,
            "importedAssets": imported_assets,
            "warnings": warnings
        });
        let name = css_path
            .file_stem()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| "导入主题".to_string());
        let name: String = name.chars().take(40).collect();
        let meta_value = json!({
            "themeId": theme_id,
            "name": if name.trim().is_empty() { "导入主题".to_string() } else { name },
            "kind": "imported",
            "builtinFont": null,
            "cssScopeId": scope_id,
            "report": report,
            "createdAt": now_millis()
        });
        atomic_write_file(&theme_dir.join("theme.css"), scoped.as_bytes())?;
        atomic_write_file(&theme_dir.join("live.css"), b"")?;
        let meta_raw = serde_json::to_vec_pretty(&meta_value).map_err(|error| {
            AppError::save_failed("序列化主题元数据失败。").with_details(error.to_string())
        })?;
        atomic_write_file(&theme_dir.join("meta.json"), &meta_raw)?;
        warnings.clear();
        Ok(json!({ "theme": meta_value, "report": report }))
    }

    pub fn css(&self, theme_id: &str) -> AppResult<String> {
        if theme_id == "default" || theme_id == "serif" || theme_id == "minimal" {
            return Ok(String::new());
        }
        let path = self.paths.themes_dir.join(theme_id).join("compiled.css");
        fs::read_to_string(path).map_err(|_| AppError::new("THEME_INVALID", "主题样式不存在。"))
    }
}

/* ----------------------------- 主题导入辅助 ----------------------------- */

const ALLOWED_ASSET_EXT: &[&str] = &[
    "woff", "woff2", "ttf", "otf", "png", "jpg", "jpeg", "gif", "webp", "svg",
];

fn asset_mime(ext: &str) -> &'static str {
    match ext {
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// 把本地 `url(...)` 资源内联为 data URL；远程资源替换为 none 并计数。
fn inline_theme_assets(
    css: &str,
    source_dir: &std::path::Path,
    theme_dir: &std::path::Path,
    asset_dir: &std::path::Path,
) -> AppResult<(String, usize, usize, Vec<String>)> {
    use base64::Engine;
    let pattern = regex::Regex::new(r#"url\(\s*['"]?([^'")]+)['"]?\s*\)"#).unwrap();
    let mut output = String::with_capacity(css.len());
    let mut last = 0usize;
    let mut imported = 0usize;
    let mut remote_blocked = 0usize;
    let mut warnings: Vec<String> = Vec::new();
    let _ = theme_dir;
    for caps in pattern.captures_iter(css) {
        let whole = caps.get(0).unwrap();
        output.push_str(&css[last..whole.start()]);
        last = whole.end();
        let target = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
        if target.is_empty() || target.starts_with("data:") || target.starts_with('#') {
            output.push_str(whole.as_str());
            continue;
        }
        let lower = target.to_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("//")
        {
            remote_blocked += 1;
            output.push_str("none");
            continue;
        }
        if imported >= 30 {
            warnings.push("主题资源数量超过 30 个，多余资源未导入。".to_string());
            output.push_str("none");
            continue;
        }
        let clean = target.split(['?', '#']).next().unwrap_or(target);
        let candidate = source_dir.join(clean);
        let resolved = match candidate.canonicalize() {
            Ok(path) => path,
            Err(_) => {
                warnings.push(format!("主题资源缺失：{target}"));
                output.push_str("none");
                continue;
            }
        };
        let real_source_dir = source_dir
            .canonicalize()
            .unwrap_or_else(|_| source_dir.to_path_buf());
        if !resolved.starts_with(&real_source_dir) {
            warnings.push(format!("资源路径越界已忽略：{target}"));
            output.push_str("none");
            continue;
        }
        let ext = resolved
            .extension()
            .map(|value| value.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if !ALLOWED_ASSET_EXT.contains(&ext.as_str()) {
            warnings.push(format!("不支持的主题资源类型：{target}"));
            output.push_str("none");
            continue;
        }
        let meta = match fs::metadata(&resolved) {
            Ok(meta) if meta.is_file() && meta.len() <= 5 * 1024 * 1024 => meta,
            _ => {
                warnings.push(format!("主题资源缺失或过大：{target}"));
                output.push_str("none");
                continue;
            }
        };
        let _ = meta;
        match fs::read(&resolved) {
            Ok(bytes) => {
                let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
                let _ = asset_dir;
                output.push_str(&format!(
                    "url(\"data:{};base64,{}\")",
                    asset_mime(&ext),
                    encoded
                ));
                imported += 1;
            }
            Err(_) => {
                warnings.push(format!("主题资源读取失败：{target}"));
                output.push_str("none");
            }
        }
    }
    output.push_str(&css[last..]);
    Ok((output, imported, remote_blocked, warnings))
}

/// 给选择器加上主题作用域属性；@media/@supports 递归处理，@font-face/@keyframes 原样保留。
fn scope_css(css: &str, scope_id: &str) -> (String, usize) {
    let attr = format!("[data-doc-theme=\"{scope_id}\"]");
    let mut count = 0usize;
    let scoped = process_css(css, &attr, &mut count);
    (scoped, count)
}

fn process_css(input: &str, attr: &str, rule_count: &mut usize) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        // 跳过多余空白并原样保留
        let prelude_start = i;
        let mut in_string: Option<u8> = None;
        let mut found: Option<(usize, u8)> = None;
        let mut j = i;
        while j < bytes.len() {
            let byte = bytes[j];
            if let Some(quote) = in_string {
                if byte == b'\\' {
                    j += 2;
                    continue;
                }
                if byte == quote {
                    in_string = None;
                }
            } else if byte == b'"' || byte == b'\'' {
                in_string = Some(byte);
            } else if byte == b'{' || byte == b';' {
                found = Some((j, byte));
                break;
            }
            j += 1;
        }
        let Some((pos, marker)) = found else {
            out.push_str(&input[prelude_start..]);
            break;
        };
        let prelude = input[prelude_start..pos].trim();
        if marker == b';' {
            // 顶层语句：丢弃远程 @import，其余保留
            let lower = prelude.to_lowercase();
            if lower.starts_with("@import")
                && (lower.contains("http://") || lower.contains("https://") || lower.contains("//"))
            {
                // 阻止远程样式表加载
            } else if !prelude.is_empty() {
                out.push_str(prelude);
                out.push(';');
            }
            i = pos + 1;
            continue;
        }
        // 查找匹配的右花括号
        let mut depth = 1usize;
        let mut k = pos + 1;
        let mut inner_string: Option<u8> = None;
        while k < bytes.len() && depth > 0 {
            let byte = bytes[k];
            if let Some(quote) = inner_string {
                if byte == b'\\' {
                    k += 2;
                    continue;
                }
                if byte == quote {
                    inner_string = None;
                }
            } else if byte == b'"' || byte == b'\'' {
                inner_string = Some(byte);
            } else if byte == b'{' {
                depth += 1;
            } else if byte == b'}' {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            k += 1;
        }
        if depth != 0 {
            // 不完整的规则：原样保留剩余内容
            out.push_str(&input[prelude_start..]);
            break;
        }
        let inner = &input[pos + 1..k];
        if prelude.starts_with('@') {
            let lower = prelude.to_lowercase();
            let name = lower.split_whitespace().next().unwrap_or("");
            let nested = matches!(
                name,
                "@media" | "@supports" | "@layer" | "@container" | "@document" | "@scope"
            );
            if nested {
                let inner_scoped = process_css(inner, attr, rule_count);
                out.push_str(&format!("{prelude} {{ {inner_scoped} }}"));
            } else {
                out.push_str(&format!("{prelude} {{{inner}}}"));
            }
        } else if !prelude.is_empty() {
            let scoped_selectors: Vec<String> = prelude
                .split(',')
                .map(|selector| scope_selector(selector.trim(), attr))
                .collect();
            out.push_str(&format!("{} {{{inner}}}", scoped_selectors.join(", ")));
            *rule_count += 1;
        }
        i = k + 1;
    }
    out
}

fn scope_selector(selector: &str, attr: &str) -> String {
    if selector.is_empty() || selector.contains("[data-doc-theme") {
        return selector.to_string();
    }
    match selector {
        ":root" | "html" | "body" | ":where(html)" | ":where(body)" => attr.to_string(),
        _ => {
            // 以 :root/html/body 开头的复合选择器替换前缀为作用域属性
            for prefix in [":root", "html", "body"] {
                if let Some(rest) = selector.strip_prefix(prefix) {
                    if rest.is_empty() {
                        return attr.to_string();
                    }
                    if rest.starts_with(|ch: char| {
                        matches!(ch, ' ' | '.' | '[' | ':' | '#' | '>' | '+')
                    }) {
                        let trimmed = rest.trim_start();
                        if trimmed.is_empty() {
                            return attr.to_string();
                        }
                        if rest.starts_with(' ') {
                            return format!("{attr} {trimmed}");
                        }
                        return format!("{attr}{rest}");
                    }
                }
            }
            format!("{attr} {selector}")
        }
    }
}

/// 粗略统计主题覆盖的排版元素，生成兼容性报告。
fn coverage_report(css: &str) -> (Vec<String>, Vec<String>, Vec<String>) {
    let lower = css.to_lowercase();
    let mut covered = Vec::new();
    let mut missing = Vec::new();
    for tag in [
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "p",
        "blockquote",
        "ul",
        "ol",
        "table",
        "code",
        "pre",
        "img",
        "a",
        "hr",
    ] {
        let pattern =
            regex::Regex::new(&format!(r"(?m)(^|[\s,>+~]){tag}([\s,.:#\[{{>+~]|$)")).unwrap();
        if pattern.is_match(&lower) {
            covered.push(tag.to_string());
        } else {
            missing.push(tag.to_string());
        }
    }
    let mut b_covered = Vec::new();
    for tag in ["strong", "em", "del", "mark", "kbd"] {
        let pattern = regex::Regex::new(&format!(r"(^|[\s,>+~]){tag}([\s,.:#\[{{>+~]|$)")).unwrap();
        if pattern.is_match(&lower) {
            b_covered.push(tag.to_string());
        }
    }
    (covered, b_covered, missing)
}
