/**
 * Windows 文件关联图标：决定资源管理器里 .md / .markdown 显示哪张图标。
 * 与应用自身图标（窗口、托盘、安装包的「白底 A」）完全分开：
 * 应用图标由 resources/icon.png 决定，这里只改关联 ProgID 的 DefaultIcon。
 *
 * 写注册表只落在 HKCU\Software\Classes（无需管理员），优先级高于安装器写在
 * HKLM 的同名键，因此既能覆盖旧版本「图标=exe」的默认值，也不会动别人的关联。
 */

import { execFile } from 'node:child_process'
import { existsSync } from 'node:fs'
import { basename, join } from 'node:path'
import { app } from 'electron'
import { isMdFileIconId, MD_FILE_ICONS } from '@shared/fileIcon'
import { logger } from '../utils/logger'

/** 安装器注册的 ProgID；两个扩展共用同一个类，图标也只需改一处 */
const APP_PROG_ID = 'MarkdownAiIDE.markdown'
/** 接管的扩展名 */
const EXTENSIONS = ['md', 'markdown']

/** 一次关联探测的结果：某个扩展当前指向哪个 ProgID、是否真实存在、交给谁打开 */
interface AssocState {
  ext: string
  progId: string | null
  /** ProgID 键是否存在；不存在说明是卸载残留（悬空关联） */
  progExists: boolean
  /** 该 ProgID 注册的打开命令 */
  command: string | null
  /** 该 ProgID 当前的 DefaultIcon 值，用于判断是否已经换过 */
  icon: string | null
  /** ProgID 的显示描述，用于向用户说明「现在是谁在占着」 */
  label: string | null
}

/** 换图标的结果：ok 表示系统里的关联图标已经指向所选图标 */
export interface MdFileIconApplyResult {
  ok: boolean
  /** 直接展示给用户的说明，包含失败原因 */
  message: string
}

/** 图标目录候选：打包后在 resources/md-icons，开发时在项目 resources 下 */
function iconDirs(): string[] {
  return [
    join(process.resourcesPath, 'md-icons'),
    join(app.getAppPath(), 'resources', 'md-icons'),
    join(__dirname, '../../resources/md-icons'),
    join(process.cwd(), 'resources', 'md-icons')
  ]
}

/** 找到某款图标的 .ico 绝对路径；找不到返回 null（例如打包时漏了资源） */
export function mdIconPath(id: string): string | null {
  if (!isMdFileIconId(id)) return null
  const file = `${id}.ico`
  return (
    iconDirs()
      .map((dir) => join(dir, file))
      .find((path) => existsSync(path)) ?? null
  )
}

/** PowerShell 单引号字符串，内部单引号按规矩写两遍 */
function psQuote(value: string): string {
  return `'${value.replace(/'/g, "''")}'`
}

/** 执行一段 PowerShell 并取回 UTF-8 文本；失败时抛出原始错误交给调用方兜底 */
function runPowerShell(script: string): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(
      'powershell.exe',
      [
        '-NoProfile',
        '-NonInteractive',
        '-ExecutionPolicy',
        'Bypass',
        '-Command',
        // 不设输出编码时中文 ProgID 会按控制台代码页返回，读回来是乱码
        `[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; ${script}`
      ],
      { windowsHide: true, timeout: 15000, encoding: 'utf8', maxBuffer: 1024 * 1024 },
      (error, stdout) => (error ? reject(error) : resolve(stdout.trim()))
    )
  })
}

/** 读取每个扩展名的生效关联（HKCU 优先，其次 HKLM）以及应用自身的 ProgID 状态。 */
async function readAssociationState(): Promise<AssocState[]> {
  const list = EXTENSIONS.map((ext) => psQuote(ext)).join(',')
  const script = `
$exts = @(${list})
$roots = @('HKEY_CURRENT_USER','HKEY_LOCAL_MACHINE')
function Get-KeyValue($path) {
  $key = Get-Item -Path $path -ErrorAction SilentlyContinue
  if ($key) { return $key.GetValue('') }
  return $null
}
function Find-ProgId($progId) {
  foreach ($root in $roots) {
    $path = 'Registry::' + $root + '\\Software\\Classes\\' + $progId
    if (Test-Path $path) { return $root }
  }
  return $null
}
# 命令与描述必须两个根都找：应用只往 HKCU 写 DefaultIcon，
# 一旦有了 HKCU 覆盖层，ProgID 就「存在」于 HKCU，但打开命令仍留在 HKLM。
function Find-Value($progId, $suffix) {
  foreach ($root in $roots) {
    $value = Get-KeyValue ('Registry::' + $root + '\\Software\\Classes\\' + $progId + $suffix)
    if ($value) { return $value }
  }
  return $null
}
$out = foreach ($ext in $exts) {
  $progId = $null
  foreach ($root in $roots) {
    $value = Get-KeyValue ('Registry::' + $root + '\\Software\\Classes\\.' + $ext)
    if ($value) { $progId = $value; break }
  }
  $progExists = $false
  $command = $null
  $label = $null
  $icon = $null
  if ($progId) {
    $progExists = [bool](Find-ProgId $progId)
    $command = Find-Value $progId '\\shell\\open\\command'
    $label = Find-Value $progId ''
    $icon = Find-Value $progId '\\DefaultIcon'
  }
  [ordered]@{ ext = $ext; progId = $progId; progExists = $progExists; command = $command; label = $label; icon = $icon }
}
ConvertTo-Json -InputObject @($out) -Compress -Depth 4
`
  const raw = await runPowerShell(script)
  const parsed = JSON.parse(raw) as AssocState | AssocState[]
  return Array.isArray(parsed) ? parsed : [parsed]
}

/** 判断一条打开命令是不是本程序注册的：比可执行文件名，兼容路径里有中文/空格 */
function commandIsOurs(command: string | null): boolean {
  if (!command) return false
  const exe = basename(process.execPath).toLowerCase()
  if (!exe || exe === 'electron.exe') return false
  return command.toLowerCase().includes(exe)
}

/** 比较 DefaultIcon 值时不纠结引号与大小写，只认「哪个文件」 */
function iconFile(value: string | null): string {
  if (!value) return ''
  return value.replace(/"/g, '').split(',')[0].trim().toLowerCase()
}

/** 通知资源管理器重读图标缓存，否则用户要重启 explorer 才能看到变化 */
async function refreshShellIcons(): Promise<void> {
  await new Promise<void>((resolve) => {
    execFile('ie4uinit.exe', ['-show'], { windowsHide: true, timeout: 8000 }, () => resolve())
  })
}

/** 把若干 ProgID 的 DefaultIcon 写成指定图标文件（写入 HKCU 覆盖层） */
async function writeDefaultIcon(progIds: string[], iconPath: string): Promise<void> {
  const value = psQuote(`"${iconPath}",0`)
  const commands = progIds.map((progId) => {
    const key = `Registry::HKEY_CURRENT_USER\\Software\\Classes\\${progId}\\DefaultIcon`
    return `New-Item -Path ${psQuote(key)} -Force | Out-Null; Set-Item -Path ${psQuote(key)} -Value ${value}`
  })
  await runPowerShell(commands.join('; '))
}

/** 修正悬空关联：把扩展名指回本程序的 ProgID，双击才不会失效 */
async function repointExtension(ext: string, progId: string): Promise<void> {
  const key = `Registry::HKEY_CURRENT_USER\\Software\\Classes\\.${ext}`
  await runPowerShell(
    `New-Item -Path ${psQuote(key)} -Force | Out-Null; Set-Item -Path ${psQuote(key)} -Value ${psQuote(progId)}`
  )
}

/**
 * 应用文稿图标。
 * - 只改「打开命令指向本程序」的关联；别人家的关联一律不碰。
 * - 卸载残留的悬空关联（原程序已删、ProgID 不存在）会被指回本程序再换图标。
 */
export async function applyMdFileIcon(id: string): Promise<MdFileIconApplyResult> {
  if (process.platform !== 'win32') {
    return { ok: false, message: '系统文件图标目前只在 Windows 上生效。' }
  }
  // 开发进程是 electron.exe，没有自己的文件关联；写注册表只会污染系统
  if (!app.isPackaged) {
    return { ok: false, message: '开发模式不改动系统文件关联，安装版里切换才会生效。' }
  }
  const iconPath = mdIconPath(id)
  if (!iconPath) {
    return { ok: false, message: '缺少图标资源，请重新安装应用后再试。' }
  }

  let state: AssocState[]
  try {
    state = await readAssociationState()
  } catch (error) {
    logger.warn('fileIcon', '读取文件关联失败', {
      message: error instanceof Error ? error.message : String(error)
    })
    return { ok: false, message: '读取系统文件关联失败，稍后再试。' }
  }

  const owned = state.filter((item) => item.progExists && commandIsOurs(item.command))
  const targets = [...new Set(owned.map((item) => item.progId as string))]
  const covered = owned.map((item) => item.ext)

  // 悬空关联：扩展名指向一个已经不存在的 ProgID（多半是别的编辑器卸载残留）。
  // 只有本程序确实注册了可用的打开命令，才敢把扩展名指回去，避免把双击改坏。
  const dangling = state.filter((item) => item.progId && !item.progExists)
  if (dangling.length) {
    const repairTo =
      targets[0] ?? ((await isProgIdRegistered(APP_PROG_ID).catch(() => false)) ? APP_PROG_ID : null)
    if (repairTo) {
      for (const item of dangling) {
        await repointExtension(item.ext, repairTo)
        covered.push(item.ext)
      }
      targets.push(repairTo)
      logger.info('fileIcon', '修复悬空关联', {
        exts: dangling.map((item) => item.ext),
        progId: repairTo
      })
    }
  }

  if (!targets.length) {
    const foreign = state.find((item) => item.progExists && item.progId)
    const name = foreign?.label || foreign?.progId
    return {
      ok: false,
      message: name
        ? `现在 .md 由「${name}」打开，系统会按它的图标显示；把小彭友设为 .md 的默认程序后再来换图标。`
        : '系统里还没有小彭友的 .md 关联，安装版会注册；开发模式下图标不会生效。'
    }
  }

  try {
    // 已经是这款图标时不重复写注册表、也不刷新图标缓存，避免每次启动都闪一下
    const applied = targets.every((progId) =>
      state.some((item) => item.progId === progId && iconFile(item.icon) === iconFile(iconPath))
    )
    if (applied) {
      const option = MD_FILE_ICONS.find((item) => item.id === id)
      return { ok: true, message: `资源管理器里的文稿图标已经是「${option?.name ?? id}」。` }
    }
    await writeDefaultIcon([...new Set(targets)], iconPath)
    await refreshShellIcons()
  } catch (error) {
    logger.warn('fileIcon', '写入关联图标失败', {
      message: error instanceof Error ? error.message : String(error)
    })
    return { ok: false, message: '写入系统图标失败，可能被安全软件拦下了。' }
  }

  const option = MD_FILE_ICONS.find((item) => item.id === id)
  logger.info('fileIcon', '已切换文稿图标', { id, progIds: [...new Set(targets)], exts: covered })
  const scope = [...new Set(covered)].map((ext) => `.${ext}`).join(' / ')
  return {
    ok: true,
    message: `资源管理器里的 ${scope} 已换成「${option?.name ?? id}」，图标缓存正在刷新，稍等一下就能看到。`
  }
}

/** 判断某个 ProgID 是否注册了可用的打开命令（只看 DefaultIcon 覆盖层不算） */
async function isProgIdRegistered(progId: string): Promise<boolean> {
  const script = `
$roots = @('HKEY_CURRENT_USER','HKEY_LOCAL_MACHINE')
foreach ($root in $roots) {
  $key = Get-Item -Path ('Registry::' + $root + '\\Software\\Classes\\' + ${psQuote(progId)} + '\\shell\\open\\command') -ErrorAction SilentlyContinue
  if ($key -and $key.GetValue('')) { Write-Output 'yes'; exit }
}
Write-Output 'no'
`
  const output = await runPowerShell(script)
  return output.includes('yes')
}

/**
 * 启动时收敛一次：用户换过图标或刚升级安装包时，让注册表回到设置里选中的那一款。
 * 失败只记日志，不打扰用户（比如开发模式、或 .md 被别的程序接管）。
 */
export async function ensureMdFileIcon(id: string): Promise<void> {
  if (process.platform !== 'win32' || !app.isPackaged) return
  const result = await applyMdFileIcon(id).catch((error) => {
    logger.warn('fileIcon', '启动时校准文件图标失败', {
      message: error instanceof Error ? error.message : String(error)
    })
    return null
  })
  if (result) logger.info('fileIcon', '启动时校准文件图标', { ok: result.ok, message: result.message })
}
