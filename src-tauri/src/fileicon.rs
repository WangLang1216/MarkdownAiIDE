//! 资源管理器 `.md` 文件图标切换：仅修改当前用户（HKCU）下的 ProgID 默认图标。
//!
//! 通过 PowerShell 写入 `HKCU\Software\Classes\<ProgID>\DefaultIcon` 并通知外壳刷新图标缓存；
//! 不触碰系统级 HKLM 关联，也不改写 FileExts\UserChoice（由系统哈希保护）。

use crate::paths::AppPaths;
use serde_json::{json, Value};
use std::path::PathBuf;
use tauri::{AppHandle, Manager};

const ICON_IDS: &[&str] = &[
    "page-markdown",
    "page-lines",
    "page-heading",
    "badge-m",
    "page-outline",
];

/// 查找图标文件：优先应用资源目录，其次安装目录与开发目录。
fn icon_candidates(app: &AppHandle, paths: &AppPaths, id: &str) -> Vec<PathBuf> {
    let file = format!("{id}.ico");
    let mut candidates = Vec::new();
    if let Ok(resource_dir) = app.path().resource_dir() {
        candidates.push(resource_dir.join("md-icons").join(&file));
        candidates.push(resource_dir.join("icons").join("md-icons").join(&file));
        candidates.push(resource_dir.join("resources").join("md-icons").join(&file));
        candidates.push(resource_dir.join(&file));
    }
    candidates.push(paths.md_icons_dir.join(&file));
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("md-icons").join(&file));
            candidates.push(dir.join("resources").join("md-icons").join(&file));
            if let Some(parent) = dir.parent() {
                candidates.push(parent.join("resources").join("md-icons").join(&file));
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("resources").join("md-icons").join(&file));
        candidates.push(
            cwd.join("..")
                .join("resources")
                .join("md-icons")
                .join(&file),
        );
    }
    candidates
}

fn find_icon(app: &AppHandle, paths: &AppPaths, id: &str) -> Option<PathBuf> {
    icon_candidates(app, paths, id)
        .into_iter()
        .find(|path| path.is_file())
}

/// 运行 PowerShell 脚本并返回标准输出（失败时带 stderr 摘要）。
fn run_powershell(script: &str) -> Result<String, String> {
    let output = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        .output()
        .map_err(|error| format!("无法启动 PowerShell：{error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "PowerShell 执行失败：{}",
            stderr.trim().chars().take(200).collect::<String>()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// 解析当前 `.md` 关联的 ProgID 并写入当前用户级默认图标。
pub fn apply(app: &AppHandle, paths: &AppPaths, id: &str) -> Value {
    if !ICON_IDS.contains(&id) {
        return json!({
            "ok": false,
            "message": format!("未知的文稿图标：{id}")
        });
    }
    let Some(icon_path) = find_icon(app, paths, id) else {
        return json!({
            "ok": false,
            "message": format!("找不到图标资源 {id}.ico；开发模式请在仓库根目录运行，安装版请确认资源随包发布。")
        });
    };
    let icon_path_ps = icon_path.to_string_lossy().replace('\'', "''");
    let script = format!(
        r#"
$ErrorActionPreference = 'Stop'
$progId = $null
try {{
  $choice = Get-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.md\UserChoice' -ErrorAction SilentlyContinue
  if ($choice -and $choice.ProgId) {{ $progId = $choice.ProgId }}
}} catch {{ }}
if (-not $progId) {{
  try {{
    $cls = Get-ItemProperty -Path 'Registry::HKEY_CLASSES_ROOT\.md' -ErrorAction SilentlyContinue
    if ($cls) {{ $progId = $cls.'(default)' }}
  }} catch {{ }}
}}
if (-not $progId -or $progId -eq '') {{
  Write-Output 'RESULT=MISSING'
  exit 0
}}
$target = "HKCU:\Software\Classes\$progId\DefaultIcon"
New-Item -Path $target -Force | Out-Null
$icon = '{icon_path_ps}'
Set-Item -Path $target -Value ('"' + $icon + '",0')
try {{
  Add-Type -Namespace MoYeShell -Name Native -MemberDefinition '[DllImport("shell32.dll")] public static extern void SHChangeNotify(int wEventId, int uFlags, System.IntPtr dwItem1, System.IntPtr dwItem2);'
  [MoYeShell.Native]::SHChangeNotify(0x08000000, 0x0000, [IntPtr]::Zero, [IntPtr]::Zero)
}} catch {{ }}
Write-Output ("RESULT=OK:" + $progId)
"#
    );
    match run_powershell(&script) {
        Ok(stdout) => {
            let line = stdout
                .lines()
                .map(str::trim)
                .find(|line| line.starts_with("RESULT="))
                .unwrap_or("");
            if let Some(prog_id) = line.strip_prefix("RESULT=OK:") {
                json!({
                    "ok": true,
                    "progId": prog_id.trim(),
                    "message": "已切换资源管理器中的 .md 图标（当前用户级关联）。若未立即生效，重新打开资源管理器或刷新桌面即可。"
                })
            } else if line == "RESULT=MISSING" {
                json!({
                    "ok": false,
                    "message": "系统里尚未注册 .md 文件关联，无法切换图标；请先完成安装并打开一次 .md 文件。"
                })
            } else {
                json!({
                    "ok": false,
                    "message": "图标切换未返回预期结果，请稍后重试。"
                })
            }
        }
        Err(error) => json!({ "ok": false, "message": error }),
    }
}
