//! 资源管理器 `.md` / `.markdown` 文件图标切换：只修改当前用户（HKCU）下本程序关联 ProgID 的 DefaultIcon。
//!
//! 写入前先核对当前生效的文件关联是否指向本程序：别人家的关联一律不碰，卸载残留的
//! 悬空关联指回本程序；写入后同时调用 `SHChangeNotify` 与 `ie4uinit.exe -show` 刷新图标缓存。
//! 注意：Tauri 的 `resource_dir()` 在 Windows 上带 `\\?\` 扩展长度前缀，而资源管理器
//! 无法用这种路径加载 DefaultIcon，写入注册表前必须还原成普通路径。

use crate::paths::AppPaths;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

const ICON_IDS: &[&str] = &[
    "page-markdown",
    "page-lines",
    "page-heading",
    "badge-m",
    "page-outline",
];

/// 安装器注册的 ProgID；`.md` 与 `.markdown` 共用同一个类
const APP_PROG_ID: &str = "MarkdownAiIDE.markdown";
/// 接管的扩展名
const EXTENSIONS: &[&str] = &["md", "markdown"];

/// 图标在界面上的名字，用于提示文案
fn icon_name(id: &str) -> &'static str {
    match id {
        "page-markdown" => "折角文稿",
        "page-lines" => "三行文稿",
        "page-heading" => "标题文稿",
        "badge-m" => "墨绿徽章",
        "page-outline" => "线性文稿",
        _ => "文稿图标",
    }
}

/// 去掉 Windows 扩展长度路径前缀：`\\?\D:\…` → `D:\…`，`\\?\UNC\server\share` → `\\server\share`。
fn plain_path_text(text: &str) -> String {
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        text.to_string()
    }
}

fn plain_path(path: &Path) -> String {
    plain_path_text(&path.to_string_lossy())
}

/// PowerShell 单引号字符串，内部单引号写两遍
fn ps_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// 运行 PowerShell 脚本并返回标准输出（失败时带 stderr 摘要）
fn run_powershell(script: &str) -> Result<String, String> {
    let full = format!("[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; {script}");
    let mut command = std::process::Command::new("powershell.exe");
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
    ]);
    command.arg(&full);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let output = command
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
            candidates.push(dir.join("icons").join("md-icons").join(&file));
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

/// 找到某款图标的 `.ico` 文件，返回不带 `\\?\` 前缀的普通路径
fn find_icon(app: &AppHandle, paths: &AppPaths, id: &str) -> Option<String> {
    icon_candidates(app, paths, id)
        .into_iter()
        .find(|path| path.is_file())
        .map(|path| plain_path(&path))
}

fn field<'a>(item: &'a Value, key: &str) -> &'a str {
    item.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

fn flag(item: &Value, key: &str) -> bool {
    item.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// 读取 `.md` / `.markdown` 当前生效的关联：UserChoice 优先，其次 HKCU、HKLM 的扩展名默认值。
fn read_associations() -> Result<Vec<Value>, String> {
    let exts = EXTENSIONS
        .iter()
        .map(|ext| ps_quote(ext))
        .collect::<Vec<_>>()
        .join(",");
    let script = r#"
$exts = @(__EXTS__)
$roots = @('HKEY_CURRENT_USER','HKEY_LOCAL_MACHINE')
function Get-KeyValue($path) {
  $key = Get-Item -Path $path -ErrorAction SilentlyContinue
  if ($key) { return $key.GetValue('') }
  return $null
}
function Find-ProgId($progId) {
  foreach ($root in $roots) {
    if (Test-Path -Path ('Registry::' + $root + '\Software\Classes\' + $progId)) { return $true }
  }
  return $false
}
function Find-Value($progId, $suffix) {
  foreach ($root in $roots) {
    $value = Get-KeyValue ('Registry::' + $root + '\Software\Classes\' + $progId + $suffix)
    if ($value) { return $value }
  }
  return $null
}
$out = foreach ($ext in $exts) {
  $progId = $null
  $choice = Get-ItemProperty -Path ('Registry::HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.' + $ext + '\UserChoice') -ErrorAction SilentlyContinue
  if ($choice -and $choice.ProgId) {
    $progId = $choice.ProgId
  } else {
    foreach ($root in $roots) {
      $value = Get-KeyValue ('Registry::' + $root + '\Software\Classes\.' + $ext)
      if ($value) { $progId = $value; break }
    }
  }
  $progExists = $false
  $command = $null
  $label = $null
  $icon = $null
  if ($progId) {
    $progExists = Find-ProgId $progId
    $command = Find-Value $progId '\shell\open\command'
    $label = Find-Value $progId ''
    $icon = Find-Value $progId '\DefaultIcon'
  }
  [ordered]@{ ext = $ext; progId = $progId; progExists = $progExists; command = $command; label = $label; icon = $icon }
}
ConvertTo-Json -InputObject @($out) -Compress -Depth 4
"#
    .replace("__EXTS__", &exts);
    let raw = run_powershell(&script)?;
    let text = raw.trim();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let parsed: Value =
        serde_json::from_str(text).map_err(|error| format!("解析文件关联失败：{error}"))?;
    Ok(match parsed {
        Value::Array(items) => items,
        other => vec![other],
    })
}

/// 某个 ProgID 是否注册了可用的打开命令（只看 DefaultIcon 覆盖层不算）
fn is_prog_registered(prog_id: &str) -> bool {
    let script = r#"
$roots = @('HKEY_CURRENT_USER','HKEY_LOCAL_MACHINE')
foreach ($root in $roots) {
  $key = Get-Item -Path ('Registry::' + $root + '\Software\Classes\' + __PROG__ + '\shell\open\command') -ErrorAction SilentlyContinue
  if ($key -and $key.GetValue('')) { Write-Output 'yes'; exit }
}
Write-Output 'no'
"#
    .replace("__PROG__", &ps_quote(prog_id));
    run_powershell(&script)
        .map(|output| output.contains("yes"))
        .unwrap_or(false)
}

/// 把若干 ProgID 的 DefaultIcon 写成指定图标文件（写入 HKCU 覆盖层）
fn write_default_icon(prog_ids: &[String], icon_path: &str) -> Result<(), String> {
    let value = ps_quote(&format!("\"{icon_path}\",0"));
    let mut lines = vec!["$ErrorActionPreference = 'Stop'".to_string()];
    for prog_id in prog_ids {
        let key = ps_quote(&format!(
            "Registry::HKEY_CURRENT_USER\\Software\\Classes\\{prog_id}\\DefaultIcon"
        ));
        lines.push(format!(
            "New-Item -Path {key} -Force | Out-Null; Set-Item -Path {key} -Value {value}"
        ));
    }
    run_powershell(&lines.join("\n")).map(|_| ())
}

/// 修正悬空关联：把扩展名指回本程序注册的 ProgID
fn repoint_extension(ext: &str, prog_id: &str) -> Result<(), String> {
    let key = ps_quote(&format!(
        "Registry::HKEY_CURRENT_USER\\Software\\Classes\\.{ext}"
    ));
    let script = format!(
        "$ErrorActionPreference = 'Stop'\nNew-Item -Path {key} -Force | Out-Null\nSet-Item -Path {key} -Value {}",
        ps_quote(prog_id)
    );
    run_powershell(&script).map(|_| ())
}

/// 比较 DefaultIcon 值只认「哪个文件」，忽略引号、大小写与 `\\?\` 前缀
fn same_icon_path(value: &str, expected: &str) -> bool {
    let actual = value
        .replace('"', "")
        .split(',')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    let actual = plain_path_text(&actual).replace('/', "\\").to_lowercase();
    let expected = expected.replace('/', "\\").to_lowercase();
    !actual.is_empty() && actual == expected
}

/// 通知资源管理器重读图标缓存，让切换立即生效。
fn refresh_shell() {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "shell32")]
        extern "system" {
            fn SHChangeNotify(
                event: i32,
                flags: u32,
                item1: *const std::ffi::c_void,
                item2: *const std::ffi::c_void,
            );
        }
        const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
        const SHCNF_FLUSH: u32 = 0x1000;
        unsafe {
            SHChangeNotify(
                SHCNE_ASSOCCHANGED,
                SHCNF_FLUSH,
                std::ptr::null(),
                std::ptr::null(),
            );
        }
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("ie4uinit.exe")
            .arg("-show")
            .creation_flags(0x0800_0000)
            .status();
    }
}

/// 解析当前 `.md` / `.markdown` 关联的 ProgID 并写入当前用户级默认图标。
pub fn apply(app: &AppHandle, paths: &AppPaths, id: &str) -> Value {
    if !ICON_IDS.contains(&id) {
        return json!({
            "ok": false,
            "message": format!("未知的文稿图标：{id}")
        });
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, paths, id);
        return json!({ "ok": false, "message": "系统文件图标目前只在 Windows 上生效。" });
    }
    #[cfg(target_os = "windows")]
    {
        let Some(icon_path) = find_icon(app, paths, id) else {
            return json!({
                "ok": false,
                "message": "缺少文稿图标资源，请重新安装应用后再试。"
            });
        };
        let exe_path = std::env::current_exe()
            .ok()
            .map(|path| plain_path(&path).replace('/', "\\").to_lowercase())
            .unwrap_or_default();
        let states = match read_associations() {
            Ok(states) => states,
            Err(error) => {
                return json!({
                    "ok": false,
                    "message": format!("读取系统文件关联失败，稍后重试。（{error}）")
                });
            }
        };

        // 只改「打开命令指向本程序」的关联；别人家的关联一律不碰
        let mut targets: Vec<String> = Vec::new();
        let mut covered: Vec<String> = Vec::new();
        let owned: Vec<&Value> = states
            .iter()
            .filter(|item| {
                if !flag(item, "progExists") || exe_path.is_empty() {
                    return false;
                }
                let command = field(item, "command").replace('/', "\\").to_lowercase();
                !command.is_empty() && command.contains(&exe_path)
            })
            .collect();
        for item in &owned {
            let prog_id = field(item, "progId").to_string();
            let ext = field(item, "ext").to_string();
            if !prog_id.is_empty() && !targets.contains(&prog_id) {
                targets.push(prog_id);
            }
            if !ext.is_empty() && !covered.contains(&ext) {
                covered.push(ext);
            }
        }

        // 悬空关联：扩展名指向一个已经不存在的 ProgID（多半是卸载残留）
        let dangling: Vec<&Value> = states
            .iter()
            .filter(|item| !field(item, "progId").is_empty() && !flag(item, "progExists"))
            .collect();
        if !dangling.is_empty() {
            let repair_to = targets.first().cloned().or_else(|| {
                if is_prog_registered(APP_PROG_ID) {
                    Some(APP_PROG_ID.to_string())
                } else {
                    None
                }
            });
            if let Some(prog_id) = repair_to {
                for item in &dangling {
                    let ext = field(item, "ext");
                    if ext.is_empty() || repoint_extension(ext, &prog_id).is_err() {
                        continue;
                    }
                    if !covered.contains(&ext.to_string()) {
                        covered.push(ext.to_string());
                    }
                }
                if !targets.contains(&prog_id) {
                    targets.push(prog_id);
                }
            }
        }

        if targets.is_empty() {
            let foreign = states
                .iter()
                .find(|item| flag(item, "progExists") && !field(item, "progId").is_empty());
            let name = foreign
                .map(|item| {
                    let label = field(item, "label");
                    if label.is_empty() {
                        field(item, "progId").to_string()
                    } else {
                        label.to_string()
                    }
                })
                .unwrap_or_default();
            let message = if name.is_empty() {
                "系统里还没有小彭友的 .md 关联，完整安装一次即可注册。".to_string()
            } else {
                format!(
                    "现在 .md 由「{name}」打开，系统会按它的图标显示；请先在 Windows 设置里把小彭友设为 .md 的默认程序，再来切换图标。"
                )
            };
            return json!({ "ok": false, "message": message });
        }

        // 已经是这款图标时不重复写注册表、也不刷新图标缓存
        let already_applied = targets.iter().all(|prog_id| {
            states.iter().any(|item| {
                field(item, "progId") == prog_id.as_str()
                    && same_icon_path(field(item, "icon"), &icon_path)
            })
        });
        if already_applied {
            return json!({
                "ok": true,
                "progIds": targets,
                "exts": covered,
                "message": format!("资源管理器里的文稿图标已经是「{}」。", icon_name(id))
            });
        }

        if let Err(error) = write_default_icon(&targets, &icon_path) {
            return json!({
                "ok": false,
                "message": format!("写入系统图标失败，可能被安全软件拦下了。（{error}）")
            });
        }
        refresh_shell();
        let scope = if covered.is_empty() {
            ".md".to_string()
        } else {
            covered
                .iter()
                .map(|ext| format!(".{ext}"))
                .collect::<Vec<_>>()
                .join(" / ")
        };
        json!({
            "ok": true,
            "progIds": targets,
            "exts": covered,
            "message": format!(
                "资源管理器里的 {scope} 已换成「{}」，并已通知系统立即刷新图标缓存；若个别窗口仍显示旧图标，按 F5 刷新即可。",
                icon_name(id)
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_path_strips_verbatim_prefix() {
        assert_eq!(plain_path_text(r"\\?\D:\Tools\app\icons\a.ico"), r"D:\Tools\app\icons\a.ico");
        assert_eq!(plain_path_text(r"\\?\UNC\server\share\a.ico"), r"\\server\share\a.ico");
        assert_eq!(plain_path_text(r"D:\Tools\a.ico"), r"D:\Tools\a.ico");
    }

    #[test]
    fn same_icon_path_ignores_quotes_prefix_and_case() {
        assert!(same_icon_path(r#""D:\Tools\App\a.ico",0"#, r"D:\Tools\App\a.ico"));
        assert!(same_icon_path(r#""\\?\d:\tools\app\A.ICO",0"#, r"D:\Tools\App\a.ico"));
        assert!(!same_icon_path(r#""D:\Tools\App\b.ico",0"#, r"D:\Tools\App\a.ico"));
        assert!(!same_icon_path("", r"D:\Tools\App\a.ico"));
    }
}
