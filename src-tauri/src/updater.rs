//! 自动更新服务：检查 GitHub 公开发行版、下载安装包并启动安装。
//!
//! 与 Electron 版保持一致的状态机（`idle/checking/current/available/downloading/ready/installing/error`），
//! 通过 `moye://update-changed` 广播状态；下载完成后由用户触发安装并退出应用。

use crate::error::{AppError, AppResult};
use crate::events::{emit, EVENT_UPDATE_CHANGED};
use crate::paths::AppPaths;
use crate::utils::now_millis;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use tauri::AppHandle;

const API_LATEST: &str = "https://api.github.com/repos/WangLang1216/MarkdownAiIDE/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/WangLang1216/MarkdownAiIDE/releases";
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 维护更新状态与已下载安装包路径。
pub struct Updater {
    paths: AppPaths,
    state: Mutex<Value>,
    installer_path: Mutex<Option<PathBuf>>,
    busy: Mutex<bool>,
}

fn idle_state(message: &str) -> Value {
    json!({
        "phase": "idle",
        "release": null,
        "percent": 0,
        "message": message
    })
}

fn stable_version(tag: &str) -> Option<(u32, u32, u32)> {
    let cleaned = tag.trim().trim_start_matches('v');
    let mut parts = cleaned.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn is_newer(release: &str, installed: &str) -> bool {
    let current = stable_version(installed.split('-').next().unwrap_or(installed));
    let offered = stable_version(release);
    match (current, offered) {
        (Some(current), Some(offered)) => offered > current,
        _ => false,
    }
}

/// 从发行资产中挑选当前平台可安装的安装包。
fn pick_installer(assets: &[Value]) -> Option<(String, String)> {
    let candidates: Vec<(String, String)> = assets
        .iter()
        .filter_map(|asset| {
            let name = asset.get("name").and_then(Value::as_str)?.to_string();
            let url = asset
                .get("browser_download_url")
                .and_then(Value::as_str)?
                .to_string();
            Some((name, url))
        })
        .collect();
    #[cfg(target_os = "windows")]
    {
        if let Some((name, url)) = candidates.iter().find(|(name, _)| {
            let lower = name.to_lowercase();
            lower.ends_with(".exe") || lower.ends_with(".msi")
        }) {
            return Some((name.clone(), url.clone()));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some((name, url)) = candidates.iter().find(|(name, _)| name.ends_with(".dmg")) {
            return Some((name.clone(), url.clone()));
        }
    }
    candidates.into_iter().next()
}

impl Updater {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            state: Mutex::new(idle_state("")),
            installer_path: Mutex::new(None),
            busy: Mutex::new(false),
        }
    }

    pub fn snapshot(&self) -> Value {
        self.state.lock().unwrap().clone()
    }

    fn set_state(&self, app: &AppHandle, next: Value) -> Value {
        *self.state.lock().unwrap() = next.clone();
        let _ = emit(app, EVENT_UPDATE_CHANGED, next.clone());
        next
    }

    /// 检查最新版本；只比较稳定版号（`vX.Y.Z`）。
    pub async fn check(&self, app: &AppHandle) -> Value {
        {
            let mut busy = self.busy.lock().unwrap();
            if *busy {
                return self.snapshot();
            }
            *busy = true;
        }
        self.set_state(
            app,
            json!({ "phase": "checking", "release": null, "percent": 0, "message": "" }),
        );
        let client = match reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
        {
            Ok(client) => client,
            Err(error) => {
                *self.busy.lock().unwrap() = false;
                return self.set_state(
                    app,
                    json!({
                        "phase": "error",
                        "release": null,
                        "percent": 0,
                        "message": format!("创建网络客户端失败：{error}")
                    }),
                );
            }
        };
        let response = client
            .get(API_LATEST)
            .header("user-agent", "MoYe-MarkdownIDE-Updater")
            .header("accept", "application/vnd.github+json")
            .send()
            .await;
        *self.busy.lock().unwrap() = false;
        let response = match response {
            Ok(response) => response,
            Err(_) => {
                return self.set_state(
                    app,
                    json!({
                        "phase": "error",
                        "release": null,
                        "percent": 0,
                        "message": "无法连接 GitHub，请检查网络后重试。"
                    }),
                )
            }
        };
        let status = response.status();
        if !status.is_success() {
            let message = if status.as_u16() == 403 || status.as_u16() == 429 {
                "GitHub 接口访问受限（匿名请求限流），可稍后重试，或直接到发行页下载。"
            } else {
                "无法连接 GitHub，请检查网络后重试。"
            };
            return self.set_state(
                app,
                json!({ "phase": "error", "release": null, "percent": 0, "message": message }),
            );
        }
        let meta: Value = match response.json().await {
            Ok(value) => value,
            Err(_) => {
                return self.set_state(
                    app,
                    json!({
                        "phase": "error",
                        "release": null,
                        "percent": 0,
                        "message": "GitHub 返回内容无法解析。"
                    }),
                )
            }
        };
        let tag = meta
            .get("tag_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if stable_version(&tag).is_none() {
            return self.set_state(
                app,
                json!({
                    "phase": "current",
                    "release": null,
                    "percent": 0,
                    "message": "暂未找到公开发行版。"
                }),
            );
        }
        if !is_newer(&tag, CURRENT_VERSION) {
            return self.set_state(
                app,
                json!({
                    "phase": "current",
                    "release": null,
                    "percent": 0,
                    "message": "当前已是最新版本。"
                }),
            );
        }
        let version = tag.trim_start_matches('v').to_string();
        let title = meta
            .get("name")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("版本 {version}"));
        let notes = meta
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let published_at = meta
            .get("published_at")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let assets = meta
            .get("assets")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let installer = pick_installer(&assets);
        let release = json!({
            "version": version,
            "title": title,
            "notes": notes,
            "publishedAt": published_at,
            "url": format!("{RELEASE_PAGE}/tag/{tag}"),
            "canInstall": installer.is_some()
        });
        self.set_state(
            app,
            json!({
                "phase": "available",
                "release": release,
                "percent": 0,
                "message": ""
            }),
        )
    }

    /// 下载更新安装包并报告进度；重复调用返回当前状态。
    pub async fn download(self: &std::sync::Arc<Self>, app: AppHandle) -> Value {
        let snapshot = self.snapshot();
        let phase = snapshot.get("phase").and_then(Value::as_str).unwrap_or("");
        // 只有等待下载或上次下载失败时才真正发起下载；失败后允许直接重试。
        if phase != "available" && phase != "error" {
            return snapshot;
        }
        if !snapshot.pointer("/release/canInstall").and_then(Value::as_bool).unwrap_or(false) {
            return snapshot;
        }
        {
            let mut busy = self.busy.lock().unwrap();
            if *busy {
                return snapshot;
            }
            *busy = true;
        }
        let release_value = snapshot.get("release").cloned().unwrap_or(Value::Null);
        let release_url = snapshot
            .pointer("/release/url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let _ = release_url;
        let target = snapshot
            .pointer("/release/version")
            .and_then(Value::as_str)
            .unwrap_or("update")
            .to_string();
        // 立即进入下载态，让界面给出反馈并禁用按钮，避免点了没反应。
        self.set_state(
            &app,
            json!({
                "phase": "downloading",
                "release": release_value.clone(),
                "percent": 0,
                "message": "正在准备下载更新…"
            }),
        );
        let failure = |updater: &Self, message: &str| {
            *updater.busy.lock().unwrap() = false;
            updater.set_state(
                &app,
                json!({
                    "phase": "error",
                    "release": release_value.clone(),
                    "percent": 0,
                    "message": message
                }),
            )
        };
        // 重新从 API 获取资产地址（检查结果不缓存下载直链，避免过期）
        let assets = {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build();
            let result = match client {
                Ok(client) => client
                    .get(API_LATEST)
                    .header("user-agent", "MoYe-MarkdownIDE-Updater")
                    .header("accept", "application/vnd.github+json")
                    .send()
                    .await
                    .ok(),
                Err(_) => None,
            };
            match result {
                Some(response) if response.status().is_success() => response
                    .json::<Value>()
                    .await
                    .ok()
                    .and_then(|value| value.get("assets").and_then(Value::as_array).cloned())
                    .unwrap_or_default(),
                _ => Vec::new(),
            }
        };
        let Some((name, url)) = pick_installer(&assets) else {
            return failure(self, "无法获取更新安装包，请稍后重试或到发行页手动下载。");
        };
        let dir = self.paths.cache_dir.join("updates");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(&name);
        let response = match reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(300))
            .build()
        {
            Ok(client) => client
                .get(&url)
                .header("user-agent", "MoYe-MarkdownIDE-Updater")
                .send()
                .await,
            Err(_) => return failure(self, "下载更新失败，请稍后重试或到发行页手动下载。"),
        };
        let response = match response {
            Ok(response) if response.status().is_success() => response,
            _ => return failure(self, "下载更新失败，请稍后重试或到发行页手动下载。"),
        };
        let total = response.content_length().unwrap_or(0);
        let mut downloaded = 0u64;
        let mut last_percent = 0u64;
        let mut stream = response.bytes_stream();
        let mut file = match std::fs::File::create(&path) {
            Ok(file) => file,
            Err(_) => return failure(self, "无法创建更新缓存文件。"),
        };
        use futures_util::StreamExt;
        use std::io::Write;
        while let Some(chunk) = stream.next().await {
            let Ok(chunk) = chunk else {
                return failure(self, "下载更新中断，请重试。");
            };
            if std::io::Write::write_all(&mut file, &chunk).is_err() {
                return failure(self, "写入更新缓存失败。");
            }
            downloaded += chunk.len() as u64;
            let percent = if total > 0 {
                downloaded * 100 / total
            } else {
                0
            };
            if percent >= last_percent + 5 || percent == 100 {
                last_percent = percent;
                self.set_state(
                    &app,
                    json!({
                        "phase": "downloading",
                        "release": release_value.clone(),
                        "percent": percent,
                        "message": "正在下载更新…"
                    }),
                );
            }
        }
        let _ = file.flush();
        *self.busy.lock().unwrap() = false;
        *self.installer_path.lock().unwrap() = Some(path);
        let mut ready_release = release_value;
        if let Some(object) = ready_release.as_object_mut() {
            object.insert("version".to_string(), json!(target));
        }
        self.set_state(
            &app,
            json!({
                "phase": "ready",
                "release": ready_release,
                "percent": 100,
                "message": "更新已下载，可以安装。"
            }),
        )
    }

    /// 启动安装程序并退出当前进程。
    pub fn install(&self, app: &AppHandle) -> AppResult<()> {
        let path = self.installer_path.lock().unwrap().clone();
        let Some(path) = path.filter(|path| path.exists()) else {
            return Err(AppError::new(
                "CAPABILITY_MISSING",
                "尚未下载更新安装包，当前无法安装。",
            ));
        };
        let state = self.snapshot();
        let release = state.get("release").cloned().unwrap_or(Value::Null);
        self.set_state(
            app,
            json!({
                "phase": "installing",
                "release": release,
                "percent": 100,
                "message": "正在启动安装程序…"
            }),
        );
        #[cfg(target_os = "windows")]
        {
            // 支持静默安装参数的安装器直接静默运行；否则交给系统执行
            let spawned = if path
                .extension()
                .map(|ext| ext.to_string_lossy().to_lowercase() == "exe")
                .unwrap_or(false)
            {
                std::process::Command::new(&path).arg("/S").spawn()
            } else {
                std::process::Command::new(&path).spawn()
            };
            if spawned.is_err() {
                return Err(AppError::new("UNKNOWN", "启动安装程序失败。"));
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            std::process::Command::new("open")
                .arg(&path)
                .spawn()
                .map_err(|error| {
                    AppError::new("UNKNOWN", "启动安装程序失败。").with_details(error.to_string())
                })?;
        }
        app.exit(0);
        Ok(())
    }
}

/// 供更新状态时间戳使用的辅助（保留字段语义一致）。
#[allow(dead_code)]
pub fn current_timestamp() -> u64 {
    now_millis()
}
