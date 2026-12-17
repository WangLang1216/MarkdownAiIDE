//! 联网服务：搜索、网页正文抓取与浏览器渲染兜底。
//!
//! 所有出站请求都校验目标地址，拒绝本机/内网/云元数据地址；抓取不携带 Cookie，
//! 不执行页面脚本。浏览器渲染使用本机 Edge/Chrome 无头模式作为兜底。
//! 仅在设置中开启「联网与搜索」后可用。

use crate::error::{AppError, AppResult};
use crate::secrets::SecretService;
use crate::utils::now_millis;
use regex::Regex;
use serde_json::{json, Value};
use std::net::IpAddr;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// 搜索密钥在凭据服务中的引用名。
pub const WEB_SECRET_REF: &str = "web:search";

const SEARCH_TIMEOUT_MS: u64 = 15_000;
const MAX_JSON_BYTES: usize = 512 * 1024;
const MAX_PAGE_BYTES: usize = 2 * 1024 * 1024;
const SNIPPET_LIMIT: usize = 400;
const MAX_REDIRECTS: usize = 4;

fn re_comment() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)<!--.*?-->").unwrap())
}

fn re_title() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap())
}

fn re_h1() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<h1[^>]*>(.*?)</h1>").unwrap())
}

fn re_article() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<article[^>]*>(.*?)</article>").unwrap())
}

fn re_main() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<main[^>]*>(.*?)</main>").unwrap())
}

fn re_body() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<body[^>]*>(.*?)</body>").unwrap())
}

/// 判断地址是否属于必须拒绝的网段（本机、内网、链路本地与保留段）。
pub fn is_blocked_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            let (a, b) = (octets[0], octets[1]);
            a == 0
                || a == 10
                || a == 127
                || (a == 169 && b == 254)
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && b == 168)
                || (a == 100 && (64..=127).contains(&b))
                || (a == 198 && (b == 18 || b == 19))
                || a >= 224
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unspecified() {
                return true;
            }
            let first = v6.segments()[0];
            // fe80::/10、fc00::/7 唯一本地地址
            if (first & 0xffc0) == 0xfe80 || (first & 0xfe00) == 0xfc00 {
                return true;
            }
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_ip(&IpAddr::V4(mapped));
            }
            false
        }
    }
}

/// 校验目标 URL：仅 http/https、无账号密码、主机解析结果全部为公网地址。
async fn resolve_public_url(url: &reqwest::Url) -> AppResult<std::net::SocketAddr> {
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(AppError::new(
            "SOURCE_UNREADABLE",
            "只支持 http/https 链接。",
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AppError::new(
            "SOURCE_UNREADABLE",
            "链接中不能包含账号密码。",
        ));
    }
    let host = url
        .host_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| AppError::new("SOURCE_UNREADABLE", "链接缺少主机名。"))?;
    let lower = host.to_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return Err(AppError::new("SOURCE_UNREADABLE", "不允许访问本机地址。"));
    }
    let port = url.port_or_known_default().unwrap_or(80);
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_blocked_ip(&ip) {
            return Err(AppError::new(
                "SOURCE_UNREADABLE",
                "该链接指向本机或内网地址，已被拒绝。",
            ));
        }
        return Ok(std::net::SocketAddr::new(ip, port));
    }
    let addrs = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| AppError::new("SOURCE_UNREADABLE", "域名无法解析。"))?;
    let addrs: Vec<std::net::SocketAddr> = addrs.collect();
    if addrs.is_empty() {
        return Err(AppError::new("SOURCE_UNREADABLE", "域名无法解析。"));
    }
    for addr in &addrs {
        if is_blocked_ip(&addr.ip()) {
            return Err(AppError::new(
                "SOURCE_UNREADABLE",
                "该链接指向本机或内网地址，已被拒绝。",
            ));
        }
    }
    Ok(addrs[0])
}

fn decode_entities(input: &str) -> String {
    let named = |name: &str| -> Option<&'static str> {
        match name {
            "amp" => Some("&"),
            "lt" => Some("<"),
            "gt" => Some(">"),
            "quot" => Some("\""),
            "apos" => Some("'"),
            "nbsp" => Some(" "),
            "mdash" => Some("—"),
            "ndash" => Some("–"),
            "hellip" => Some("…"),
            "middot" => Some("·"),
            "copy" => Some("©"),
            "reg" => Some("®"),
            _ => None,
        }
    };
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '&' {
            if let Some(semi_rel) = chars[i + 1..].iter().position(|ch| *ch == ';') {
                let semi = i + 1 + semi_rel;
                if semi - i <= 10 {
                    let entity: String = chars[i + 1..semi].iter().collect();
                    let decoded = if let Some(hex) = entity
                        .strip_prefix("#x")
                        .or_else(|| entity.strip_prefix("#X"))
                    {
                        u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                    } else if let Some(dec) = entity.strip_prefix('#') {
                        dec.parse::<u32>().ok().and_then(char::from_u32)
                    } else {
                        named(&entity.to_lowercase()).and_then(|value| value.chars().next())
                    };
                    if let Some(ch) = decoded {
                        out.push(ch);
                        i = semi + 1;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn strip_tags(value: &str) -> String {
    let stripped = Regex::new(r"(?s)<[^>]+>")
        .map(|re| re.replace_all(value, " ").to_string())
        .unwrap_or_else(|_| value.to_string());
    decode_entities(&stripped)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 轻量正文提取：去掉脚本、导航与页脚，优先 article/main。
pub fn extract_html(html: &str) -> (String, String) {
    let title_match = re_title()
        .captures(html)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str())
        .or_else(|| {
            re_h1()
                .captures(html)
                .and_then(|caps| caps.get(1))
                .map(|m| m.as_str())
        });
    let title = title_match
        .map(strip_tags)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "网页参考".to_string());

    let cleaned = re_comment().replace_all(html, " ").to_string();
    let mut cleaned = strip_block(
        &cleaned,
        "script|style|noscript|svg|iframe|form|button|canvas|template",
    );
    cleaned = strip_block(&cleaned, "nav|footer|header|aside");

    let article = re_article()
        .captures(&cleaned)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().to_string());
    let main = re_main()
        .captures(&cleaned)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().to_string());
    let body = article.or(main).unwrap_or_else(|| {
        re_body()
            .captures(&cleaned)
            .and_then(|caps| caps.get(1))
            .map(|m| m.as_str().to_string())
            .unwrap_or_else(|| cleaned.clone())
    });

    let replaced = replace_ci(&body, r"(?i)<br\s*/?>", "\n");
    let replaced = Regex::new(r"(?i)</(p|div|section|li|h[1-6]|tr|blockquote|pre)>")
        .map(|re| re.replace_all(&replaced, "\n").to_string())
        .unwrap_or(replaced);
    let replaced = replace_ci(&replaced, r"(?i)<li[^>]*>", "• ");
    let replaced = Regex::new(r"(?s)<[^>]+>")
        .map(|re| re.replace_all(&replaced, " ").to_string())
        .unwrap_or(replaced);
    let text = decode_entities(&replaced)
        .split('\n')
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let text = Regex::new(r"\n{3,}")
        .map(|re| re.replace_all(&text, "\n\n").to_string())
        .unwrap_or(text);
    (title, text.trim().to_string())
}

fn replace_ci(input: &str, pattern: &str, replacement: &str) -> String {
    Regex::new(pattern)
        .map(|re| re.replace_all(input, replacement).to_string())
        .unwrap_or_else(|_| input.to_string())
}

fn strip_block(input: &str, tags: &str) -> String {
    let pattern = format!(r"(?is)<(?:{tags})[^>]*>.*?</(?:{tags})>");
    Regex::new(&pattern)
        .map(|re| re.replace_all(input, " ").to_string())
        .unwrap_or_else(|_| input.to_string())
}

/// 读取响应正文并限制体积。
async fn read_limited_text(response: reqwest::Response, limit: usize) -> AppResult<String> {
    let bytes = response.bytes().await.map_err(|error| {
        AppError::new("SOURCE_UNREADABLE", "读取网页内容失败。").with_details(error.to_string())
    })?;
    if bytes.len() > limit {
        return Err(AppError::new("SOURCE_UNREADABLE", "网页内容超过大小限制。"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// 抓取公开网页正文；逐跳校验重定向目标地址。
pub async fn fetch_page(raw_url: &str) -> AppResult<Value> {
    let requested_url = raw_url.trim().to_string();
    if !(requested_url.starts_with("http://") || requested_url.starts_with("https://")) {
        return Err(AppError::new(
            "SOURCE_UNREADABLE",
            "链接需要以 http:// 或 https:// 开头。",
        ));
    }
    let mut current = requested_url.clone();
    for _ in 0..=MAX_REDIRECTS {
        let url = reqwest::Url::parse(&current)
            .map_err(|_| AppError::new("SOURCE_UNREADABLE", "链接格式不正确。"))?;
        let pinned = resolve_public_url(&url).await?;
        let host = url.host_str().unwrap_or_default().to_string();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(12_000))
            .redirect(reqwest::redirect::Policy::none())
            .resolve(&host, pinned)
            .build()
            .map_err(|error| {
                AppError::new("UNKNOWN", "创建 HTTP 客户端失败。").with_details(error.to_string())
            })?;
        let response = client
            .get(url.clone())
            .header(
                "user-agent",
                "MoYe-MarkdownIDE/1.0 (+local reference reader)",
            )
            .header("accept", "text/html,application/xhtml+xml,text/plain;q=0.9")
            .send()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    AppError::new("SOURCE_UNREADABLE", "读取网页超时。")
                } else {
                    AppError::new("SOURCE_UNREADABLE", "读取网页失败，请检查网络或更换链接。")
                        .with_details(error.to_string())
                }
            })?;
        let status = response.status();
        if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .map(str::to_string)
                .ok_or_else(|| AppError::new("SOURCE_UNREADABLE", "重定向缺少目标地址。"))?;
            current = url
                .join(&location)
                .map_err(|_| AppError::new("SOURCE_UNREADABLE", "重定向地址不合法。"))?
                .to_string();
            continue;
        }
        if !status.is_success() {
            return Err(AppError::new(
                "SOURCE_UNREADABLE",
                format!("网页返回 {}，可能需要登录或已失效。", status.as_u16()),
            ));
        }
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string();
        let supported = content_type.to_lowercase();
        if !(supported.contains("text/html")
            || supported.contains("text/plain")
            || supported.contains("application/xhtml"))
        {
            return Err(AppError::new(
                "SOURCE_UNREADABLE",
                format!(
                    "不支持的内容类型：{}。",
                    if content_type.is_empty() {
                        "未知"
                    } else {
                        &content_type
                    }
                ),
            ));
        }
        let html = read_limited_text(response, MAX_PAGE_BYTES).await?;
        let (title, text) = extract_html(&html);
        if text.chars().count() < 80 {
            return Err(AppError::new(
                "SOURCE_UNREADABLE",
                "未能从页面提取正文（可能需要登录或为动态渲染页面）。",
            ));
        }
        return Ok(json!({
            "requestedUrl": requested_url,
            "finalUrl": url.to_string(),
            "title": title,
            "text": text,
            "fetchedAt": now_millis().to_string(),
            "contentType": content_type
        }));
    }
    Err(AppError::new(
        "SOURCE_UNREADABLE",
        "重定向次数过多，已停止。",
    ))
}

/// 查找本机 Edge/Chrome 可执行文件，用于无头渲染。
pub fn find_headless_browser() -> Option<std::path::PathBuf> {
    let candidates = [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        "/usr/bin/google-chrome",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    ];
    candidates
        .iter()
        .map(std::path::PathBuf::from)
        .find(|path| path.exists())
}

/// 浏览器渲染兜底：使用隐藏的无头浏览器加载页面后提取 DOM 正文。
pub async fn browse_page(raw_url: &str) -> AppResult<Value> {
    let requested_url = raw_url.trim().to_string();
    if !(requested_url.starts_with("http://") || requested_url.starts_with("https://")) {
        return Err(AppError::new(
            "SOURCE_UNREADABLE",
            "链接需要以 http:// 或 https:// 开头。",
        ));
    }
    let url = reqwest::Url::parse(&requested_url)
        .map_err(|_| AppError::new("SOURCE_UNREADABLE", "链接格式不正确。"))?;
    resolve_public_url(&url).await?;
    let browser = find_headless_browser().ok_or_else(|| {
        AppError::new(
            "CAPABILITY_MISSING",
            "未找到可用于渲染页面的 Edge/Chrome 浏览器。",
        )
    })?;
    let output = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::process::Command::new(&browser)
            .args([
                "--headless=new",
                "--disable-gpu",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-extensions",
                "--dump-dom",
                "--virtual-time-budget=8000",
                &requested_url,
            ])
            .output(),
    )
    .await
    .map_err(|_| AppError::new("SOURCE_UNREADABLE", "浏览器渲染超时。"))?
    .map_err(|error| {
        AppError::new("SOURCE_UNREADABLE", "启动无头浏览器失败。").with_details(error.to_string())
    })?;
    let html = String::from_utf8_lossy(&output.stdout).into_owned();
    let (title, text) = extract_html(&html);
    if text.chars().count() < 60 {
        return Err(AppError::new(
            "SOURCE_UNREADABLE",
            "浏览器渲染后仍未提取到足够正文。",
        ));
    }
    Ok(json!({
        "requestedUrl": requested_url,
        "finalUrl": requested_url,
        "title": title,
        "text": text,
        "fetchedAt": now_millis().to_string(),
        "contentType": "text/html"
    }))
}

/* ------------------------------ Web setting ------------------------------ */

fn setting_bool(settings: &Value, key: &str, default: bool) -> bool {
    settings
        .pointer(&format!("/web/{key}"))
        .and_then(Value::as_bool)
        .unwrap_or(default)
}

fn setting_str<'a>(settings: &'a Value, key: &str, default: &'a str) -> &'a str {
    settings
        .pointer(&format!("/web/{key}"))
        .and_then(Value::as_str)
        .unwrap_or(default)
}

/// 计算联网状态视图（与 Electron 版字段一致）。
pub fn status(settings: &Value, secrets: &SecretService) -> Value {
    let enabled = setting_bool(settings, "enabled", true);
    let provider = setting_str(settings, "provider", "tavily");
    let custom_endpoint = setting_str(settings, "endpoint", "").trim().to_string();
    let endpoint = if !custom_endpoint.is_empty() {
        if provider == "searxng" {
            custom_endpoint.trim_end_matches('/').to_string()
        } else {
            custom_endpoint
        }
    } else {
        match provider {
            "tavily" => "https://api.tavily.com/search".to_string(),
            "bocha" => "https://api.bochaai.com/v1/web-search".to_string(),
            "yuanbao" => "https://api.wsa.cloud.tencent.com/SearchPro".to_string(),
            _ => String::new(),
        }
    };
    let has_secret = secrets
        .get(WEB_SECRET_REF)
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);
    let allow_fetch = setting_bool(settings, "allowFetch", true);
    let allow_browser = setting_bool(settings, "allowBrowser", true);
    let ready = enabled
        && if provider == "searxng" {
            !endpoint.is_empty()
        } else {
            has_secret
        };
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

fn compact(value: &str, limit: usize) -> String {
    let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() > limit {
        let cut: String = normalized.chars().take(limit).collect();
        format!("{cut}…")
    } else {
        normalized
    }
}

fn text_of(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

fn map_http_error(status: u16, provider: &str) -> AppError {
    match status {
        401 | 403 => AppError::new(
            "PROVIDER_AUTH",
            "搜索服务认证失败，请在联网设置里检查密钥。",
        ),
        429 => AppError::new("PROVIDER_RATE_LIMIT", "搜索服务限流，请稍后重试。"),
        500..=599 => AppError::new("PROVIDER_ERROR", "搜索服务暂时不可用，请稍后重试。"),
        other => AppError::new(
            "PROVIDER_ERROR",
            format!("搜索服务返回 {other}（{provider}）。"),
        ),
    }
}

fn is_public_result_url(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw) else {
        return false;
    };
    if url.scheme() != "http" && url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower = host.to_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return false;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return !is_blocked_ip(&ip);
    }
    true
}

fn clean_url(raw: &str) -> String {
    match raw.find('#') {
        Some(index) => raw[..index].to_string(),
        None => raw.to_string(),
    }
}

fn collect_hits(
    items: &[Value],
    map: impl Fn(&Value) -> (String, String, String, Option<String>),
) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    let mut hits = Vec::new();
    for item in items {
        let (title, url, snippet, published_at) = map(item);
        if url.is_empty() || !is_public_result_url(&url) {
            continue;
        }
        let key = clean_url(&url);
        if !seen.insert(key.clone()) {
            continue;
        }
        hits.push(json!({
            "title": if title.is_empty() { key.clone() } else { title },
            "url": key,
            "snippet": snippet,
            "publishedAt": published_at
        }));
    }
    hits
}

async fn request_json(
    client: &reqwest::Client,
    target: &str,
    method: &str,
    headers: &[(&str, String)],
    body: Option<Value>,
    provider: &str,
) -> AppResult<Value> {
    let url = reqwest::Url::parse(target)
        .map_err(|_| AppError::invalid_input("搜索服务地址不是合法链接。"))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(AppError::invalid_input(
            "搜索服务地址需要以 http:// 或 https:// 开头。",
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AppError::invalid_input("搜索服务地址不能包含账号密码。"));
    }
    let mut builder = if method == "GET" {
        client.get(url)
    } else {
        client.post(url)
    };
    for (name, value) in headers {
        builder = builder.header(*name, value);
    }
    if let Some(payload) = body {
        builder = builder.json(&payload);
    }
    let response = builder.send().await.map_err(|error| {
        if error.is_timeout() {
            AppError::new("PROVIDER_TIMEOUT", "搜索请求超时，请检查网络或稍后重试。")
        } else {
            AppError::new("PROVIDER_ERROR", "联网检索失败，请检查网络连接。")
                .with_details(error.to_string())
        }
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(map_http_error(status.as_u16(), provider));
    }
    let text = read_limited_text(response, MAX_JSON_BYTES).await?;
    serde_json::from_str::<Value>(&text).map_err(|_| {
        AppError::new(
            "PROVIDER_ERROR",
            "搜索服务返回的不是 JSON，请检查服务地址。",
        )
    })
}

/// 按当前设置检索公网内容；返回 `{provider, query, results, answer, elapsedMs}`。
pub async fn search(
    settings: &Value,
    secrets: &SecretService,
    query: &str,
    options: &Value,
) -> AppResult<Value> {
    if !setting_bool(settings, "enabled", true) {
        return Err(AppError::new(
            "OUT_OF_SCOPE",
            "联网未开启：请在「联网与搜索」设置中打开总开关。",
        ));
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_input("搜索关键词不能为空。"));
    }
    let provider = setting_str(settings, "provider", "tavily").to_string();
    let secret = secrets
        .get(WEB_SECRET_REF)
        .unwrap_or_default()
        .trim()
        .to_string();
    if provider != "searxng" && secret.is_empty() {
        return Err(AppError::new(
            "PROVIDER_NOT_CONFIGURED",
            "尚未配置搜索服务密钥，请在「联网与搜索」中填写。",
        ));
    }
    let default_limit = settings
        .pointer("/web/maxResults")
        .and_then(Value::as_u64)
        .unwrap_or(5) as usize;
    let requested_limit = options
        .get("limit")
        .and_then(Value::as_u64)
        .map(|v| v as usize)
        .unwrap_or(default_limit);
    let limit = requested_limit.clamp(1, 10);
    let freshness = options
        .get("freshness")
        .and_then(Value::as_str)
        .filter(|value| matches!(*value, "any" | "day" | "week" | "month" | "year"))
        .unwrap_or("any")
        .to_string();
    let started = Instant::now();

    let status_view = status(settings, secrets);
    let endpoint = status_view
        .get("endpoint")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(SEARCH_TIMEOUT_MS))
        .build()
        .map_err(|error| {
            AppError::new("UNKNOWN", "创建搜索客户端失败。").with_details(error.to_string())
        })?;

    let results: Vec<Value> = match provider.as_str() {
        "bocha" => {
            let days = json!({"any": "noLimit", "day": "oneDay", "week": "oneWeek", "month": "oneMonth", "year": "oneYear"})[&freshness]
                .as_str()
                .unwrap_or("noLimit")
                .to_string();
            let data = request_json(
                &client,
                &endpoint,
                "POST",
                &[
                    ("content-type", "application/json".to_string()),
                    ("authorization", format!("Bearer {secret}")),
                ],
                Some(
                    json!({ "query": trimmed, "summary": true, "count": limit, "freshness": days }),
                ),
                "bocha",
            )
            .await?;
            if let Some(code) = data.get("code").and_then(Value::as_i64) {
                if code != 200 {
                    return Err(AppError::new(
                        "PROVIDER_ERROR",
                        format!("博查搜索返回错误：{}", text_of(data.get("msg"))),
                    ));
                }
            }
            let pages = data
                .pointer("/data/webPages/value")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            collect_hits(&pages, |item| {
                (
                    compact(&text_of(item.get("name")), 160),
                    text_of(item.get("url")),
                    compact(
                        &{
                            let summary = text_of(item.get("summary"));
                            if summary.is_empty() {
                                text_of(item.get("snippet"))
                            } else {
                                summary
                            }
                        },
                        SNIPPET_LIMIT,
                    ),
                    item.get("datePublished")
                        .and_then(Value::as_str)
                        .map(|s| s.to_string())
                        .filter(|s| !s.is_empty()),
                )
            })
        }
        "searxng" => {
            if endpoint.is_empty() {
                return Err(AppError::new(
                    "PROVIDER_NOT_CONFIGURED",
                    "请先填写 SearXNG 实例地址。",
                ));
            }
            let mut url = format!("{endpoint}/search");
            let mut params = vec![
                ("q".to_string(), trimmed.to_string()),
                ("format".to_string(), "json".to_string()),
                ("safesearch".to_string(), "1".to_string()),
            ];
            if freshness != "any" {
                params.push(("time_range".to_string(), freshness.clone()));
            }
            let query_string = params
                .iter()
                .map(|(key, value)| format!("{key}={}", urlencoding(value)))
                .collect::<Vec<_>>()
                .join("&");
            url.push('?');
            url.push_str(&query_string);
            let data = request_json(
                &client,
                &url,
                "GET",
                &[("accept", "application/json".to_string())],
                None,
                "searxng",
            )
            .await?;
            let items = data
                .get("results")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            collect_hits(&items, |item| {
                (
                    compact(&text_of(item.get("title")), 160),
                    text_of(item.get("url")),
                    compact(&text_of(item.get("content")), SNIPPET_LIMIT),
                    item.get("publishedDate")
                        .and_then(Value::as_str)
                        .map(|s| s.to_string())
                        .filter(|s| !s.is_empty()),
                )
            })
        }
        "yuanbao" => {
            let mut body = serde_json::Map::new();
            body.insert("Action".into(), json!("SearchPro"));
            body.insert("Version".into(), json!("2025-05-08"));
            body.insert("Query".into(), json!(trimmed));
            if freshness != "any" {
                let value = match freshness.as_str() {
                    "day" => "d1",
                    "week" => "d7",
                    "month" => "m1",
                    _ => "y1",
                };
                body.insert("Freshness".into(), json!(value));
            }
            let root = request_json(
                &client,
                &endpoint,
                "POST",
                &[
                    (
                        "content-type",
                        "application/json; charset=utf-8".to_string(),
                    ),
                    ("authorization", format!("Bearer {secret}")),
                ],
                Some(Value::Object(body)),
                "yuanbao",
            )
            .await?;
            let payload = root.get("Response").cloned().unwrap_or(root.clone());
            if let Some(code) = payload.pointer("/Error/Code").and_then(Value::as_str) {
                if !code.is_empty() {
                    let message = format!(
                        "元宝搜索返回 {code}：{}",
                        text_of(payload.pointer("/Error/Message"))
                    );
                    return Err(if code == "RequestLimitExceeded" {
                        AppError::new("PROVIDER_RATE_LIMIT", message)
                    } else {
                        AppError::new("PROVIDER_ERROR", message)
                    });
                }
            }
            let items = payload
                .get("Pages")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|item| match item {
                    Value::String(raw) => serde_json::from_str::<Value>(&raw).ok(),
                    other => Some(other),
                })
                .collect::<Vec<_>>();
            collect_hits(&items, |item| {
                let passage = text_of(item.get("passage"));
                let snippet = if passage.is_empty() {
                    text_of(item.get("content"))
                } else {
                    passage
                };
                let published = text_of(item.get("date"));
                let published = published
                    .split(' ')
                    .next()
                    .map(|d| d.replace('/', "-"))
                    .filter(|s| !s.is_empty());
                (
                    compact(&text_of(item.get("title")), 160),
                    text_of(item.get("url")),
                    compact(&snippet, SNIPPET_LIMIT),
                    published,
                )
            })
        }
        _ => {
            let mut payload = serde_json::Map::new();
            payload.insert("query".into(), json!(trimmed));
            payload.insert("max_results".into(), json!(limit));
            payload.insert("search_depth".into(), json!("basic"));
            payload.insert("include_answer".into(), json!(false));
            payload.insert("include_raw_content".into(), json!(false));
            payload.insert(
                "topic".into(),
                json!(if freshness == "any" {
                    "general"
                } else {
                    "news"
                }),
            );
            if freshness != "any" {
                let days = match freshness.as_str() {
                    "day" => 1,
                    "week" => 7,
                    "month" => 30,
                    _ => 365,
                };
                payload.insert("days".into(), json!(days));
            }
            let data = request_json(
                &client,
                &endpoint,
                "POST",
                &[
                    ("content-type", "application/json".to_string()),
                    ("authorization", format!("Bearer {secret}")),
                ],
                Some(Value::Object(payload)),
                "tavily",
            )
            .await?;
            let items = data
                .get("results")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            collect_hits(&items, |item| {
                (
                    compact(&text_of(item.get("title")), 160),
                    text_of(item.get("url")),
                    compact(&text_of(item.get("content")), SNIPPET_LIMIT),
                    item.get("published_date")
                        .and_then(Value::as_str)
                        .map(|s| s.to_string())
                        .filter(|s| !s.is_empty()),
                )
            })
        }
    };

    if results.is_empty() {
        return Err(AppError::new(
            "SOURCE_UNREADABLE",
            "没有检索到结果，请更换关键词或时间范围。",
        ));
    }
    Ok(json!({
        "provider": provider,
        "query": trimmed,
        "results": results.into_iter().take(limit).collect::<Vec<_>>(),
        "answer": null,
        "elapsedMs": started.elapsed().as_millis() as u64
    }))
}

/// 抓取正文前的开关校验（与 Electron 版 web.fetch 一致）。
pub async fn fetch_for_task(settings: &Value, raw_url: &str) -> AppResult<Value> {
    if !setting_bool(settings, "enabled", true) {
        return Err(AppError::new("OUT_OF_SCOPE", "联网未开启。"));
    }
    if !setting_bool(settings, "allowFetch", true) {
        return Err(AppError::new(
            "OUT_OF_SCOPE",
            "联网设置中已关闭网页抓取，只能使用搜索摘要。",
        ));
    }
    fetch_page(raw_url).await
}

/// 浏览器渲染的开关校验。
pub async fn browse_for_task(settings: &Value, raw_url: &str) -> AppResult<Value> {
    if !setting_bool(settings, "enabled", true) || !setting_bool(settings, "allowBrowser", true) {
        return Err(AppError::new(
            "OUT_OF_SCOPE",
            "联网设置中已关闭浏览器渲染或联网。",
        ));
    }
    browse_page(raw_url).await
}

fn urlencoding(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        let ch = byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            out.push(ch);
        } else if ch == ' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_private_addresses_and_parses_html() {
        assert!(is_blocked_ip(&"127.0.0.1".parse().unwrap()));
        assert!(is_blocked_ip(&"192.168.1.2".parse().unwrap()));
        assert!(is_blocked_ip(&"::1".parse().unwrap()));
        assert!(!is_blocked_ip(&"8.8.8.8".parse().unwrap()));
        let (title, text) = extract_html(
            "<html><head><title>示例 &amp; 标题</title></head><body><nav>导航</nav><article><h1>题目</h1><p>第一段内容。</p><p>第二段 &lt;内容&gt;。</p></article><script>alert(1)</script></body></html>",
        );
        assert_eq!(title, "示例 & 标题");
        assert!(text.contains("第一段内容"));
        assert!(!text.contains("alert"));
    }
}
