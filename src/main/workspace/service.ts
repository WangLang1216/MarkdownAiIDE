/**
 * 工作区服务：目录授权、真实文件树、文本搜索、可恢复删除与外部变更监听。
 * 所有路径校验都基于真实路径，字符串前缀判断不足以阻止目录穿越与符号链接逃逸。
 */

import {
  copyFile,
  mkdir,
  readdir,
  readFile,
  rename as renameFs,
  rmdir,
  stat,
  unlink,
  writeFile
} from 'node:fs/promises'
import type { Dirent } from 'node:fs'
import { basename, dirname, extname, join, relative, resolve } from 'node:path'
import { shell } from 'electron'
import chokidar, { type FSWatcher } from 'chokidar'
import type {
  FileNode,
  FileOperationResult,
  ImagePreviewData,
  WorkspaceInfo,
  WorkspaceSearchHit,
  WorkspaceTree
} from '@shared/types'
import { AppError } from '@shared/errors'
import {
  assertRealPathInside,
  isPathInside,
  newId,
  pathExists,
  readTextDocument,
  resolveInside,
  toPosix
} from '../utils/fs'
import { appPaths } from '../utils/paths'
import { logger } from '../utils/logger'

const IGNORED_DIRS = new Set([
  'node_modules',
  '.git',
  '.svn',
  '.hg',
  'dist',
  'out',
  'build',
  'release',
  '.cache',
  '.workbuddy',
  '$RECYCLE.BIN',
  'System Volume Information'
])

const TEXT_EXTENSIONS = new Set(['.md', '.markdown', '.mdx', '.txt'])
const IMAGE_MIME: Record<string, string> = {
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.gif': 'image/gif',
  '.webp': 'image/webp',
  '.bmp': 'image/bmp',
  '.svg': 'image/svg+xml',
  '.avif': 'image/avif'
}
const MAX_PREVIEW_BYTES = 24 * 1024 * 1024
const MAX_TREE_ENTRIES = 5000
const MAX_TREE_DEPTH = 10
const MAX_SEARCH_FILES = 800
const MAX_SEARCH_BYTES = 1.5 * 1024 * 1024
const MAX_FILE_BYTES = 20 * 1024 * 1024

/** 表示工作区监听到的增删改或重新扫描通知。 */
export interface WorkspaceChangeEvent {
  /** 所属工作区的标识；无工作区时用 null 表示。 */
  workspaceId: string
  /** 表示监听事件类型或需要整体刷新文件树的信号。 */
  reason: 'add' | 'change' | 'unlink' | 'addDir' | 'unlinkDir' | 'reset'
  /** 发生变化的工作区相对路径；整体刷新时不一定提供。 */
  relativePath: string
}

/** 比较两个路径是否指向同一位置（Windows 下忽略大小写） */
function samePath(a: string, b: string): boolean {
  const left = resolve(a)
  const right = resolve(b)
  return process.platform === 'win32' ? left.toLowerCase() === right.toLowerCase() : left === right
}

/** 管理工作区根目录、文件树、监听、搜索及受工作区边界约束的文件操作。 */
export class WorkspaceService {
  /** 当前显示的工作目录列表；第一项为默认目录 */
  private roots: WorkspaceInfo[] = []
  /** 当前活动目录标识：新建文稿、搜索与 Agent 默认作用在它上面 */
  private activeId: string | null = null
  /** 根路径到稳定标识的映射，切换目录后仍能保持同一 workspaceId */
  private readonly rootIds = new Map<string, string>()
  private watcher: FSWatcher | null = null
  private changeTimer: NodeJS.Timeout | null = null
  private pendingEvent: WorkspaceChangeEvent | null = null
  private onChange: ((event: WorkspaceChangeEvent) => void) | null = null

  /** 读取当前活动工作目录；未打开时返回 null。 */
  getCurrent(): WorkspaceInfo | null {
    return this.roots.find((root) => root.workspaceId === this.activeId) ?? null
  }

  /** 读取所有已显示的工作目录。 */
  listRoots(): WorkspaceInfo[] {
    return [...this.roots]
  }

  /** 获取当前活动工作目录；不存在时抛出应用错误。 */
  requireCurrent(): WorkspaceInfo {
    const current = this.getCurrent()
    if (!current) throw new AppError('OUT_OF_SCOPE', '尚未打开工作区。')
    return current
  }

  /** 按标识取目录；未指定时取当前活动目录。 */
  requireRoot(workspaceId?: string | null): WorkspaceInfo {
    if (!workspaceId) return this.requireCurrent()
    const root = this.roots.find((item) => item.workspaceId === workspaceId)
    if (!root) throw new AppError('OUT_OF_SCOPE', '目标工作目录已移除，请重新选择。')
    return root
  }

  /** 找到包含指定绝对路径的工作目录（取最深的匹配） */
  findRoot(absPath: string): WorkspaceInfo | null {
    let matched: WorkspaceInfo | null = null
    for (const root of this.roots) {
      if (!isPathInside(root.rootPath, absPath)) continue
      if (!matched || root.rootPath.length > matched.rootPath.length) matched = root
    }
    return matched
  }

  /** 注册工作区文件系统事件的监听回调。 */
  onWorkspaceChange(listener: (event: WorkspaceChangeEvent) => void): void {
    this.onChange = listener
  }

  /** 切换到指定工作区根目录：替换全部目录并启动文件监听。 */
  async open(rootPath: string): Promise<WorkspaceInfo> {
    const info = await this.resolveRootInfo(rootPath)
    this.roots = [info]
    this.activeId = info.workspaceId
    await this.restartWatcher()
    logger.info('workspace', '打开工作区', { workspaceId: info.workspaceId, roots: this.roots.length })
    return info
  }

  /** 追加一个工作目录；已存在时直接返回原目录。 */
  async addRoot(rootPath: string): Promise<WorkspaceInfo> {
    const info = await this.resolveRootInfo(rootPath)
    const existing = this.roots.find((root) => samePath(root.rootPath, info.rootPath))
    if (existing) return existing
    // 与已有目录存在包含关系时会出现重复文件，且难以判断文稿归属，直接拒绝
    const nested = this.roots.find(
      (root) => isPathInside(root.rootPath, info.rootPath) || isPathInside(info.rootPath, root.rootPath)
    )
    if (nested) {
      throw new AppError(
        'INVALID_INPUT',
        `「${info.name}」与已添加的「${nested.name}」存在包含关系，请选择其他文件夹。`
      )
    }
    this.roots = [...this.roots, info]
    if (!this.activeId) this.activeId = info.workspaceId
    await this.restartWatcher()
    logger.info('workspace', '添加工作目录', { workspaceId: info.workspaceId, roots: this.roots.length })
    return info
  }

  /** 移除一个工作目录；移除活动目录后自动切到剩余的第一项。 */
  async removeRoot(workspaceId: string): Promise<WorkspaceInfo[]> {
    this.roots = this.roots.filter((root) => root.workspaceId !== workspaceId)
    if (this.activeId === workspaceId) this.activeId = this.roots[0]?.workspaceId ?? null
    await this.restartWatcher()
    return this.listRoots()
  }

  /** 设置当前活动目录，供新建文稿、搜索与 Agent 使用。 */
  activateRoot(workspaceId: string): WorkspaceInfo | null {
    const root = this.roots.find((item) => item.workspaceId === workspaceId)
    if (!root) return null
    this.activeId = workspaceId
    return root
  }

  /** 按绝对路径切换活动目录。 */
  activateRootPath(rootPath: string): WorkspaceInfo | null {
    const root = this.roots.find((item) => samePath(item.rootPath, resolve(rootPath)))
    if (!root) return null
    this.activeId = root.workspaceId
    return root
  }

  /** 用一个新路径替换指定目录（如示例文件区迁移），其余目录保持不变。 */
  async replaceRoot(oldPath: string, newPath: string): Promise<WorkspaceInfo> {
    const info = await this.resolveRootInfo(newPath)
    const index = this.roots.findIndex((root) => samePath(root.rootPath, resolve(oldPath)))
    this.roots =
      index >= 0
        ? this.roots.map((root, position) => (position === index ? info : root))
        : [...this.roots.filter((root) => !samePath(root.rootPath, info.rootPath)), info]
    if (!this.activeId) this.activeId = info.workspaceId
    await this.restartWatcher()
    return info
  }

  /** 关闭全部工作目录并停止文件监听。 */
  async close(): Promise<void> {
    await this.stopWatcher()
    this.roots = []
    this.activeId = null
  }

  /** 校验目录并把真实路径映射为稳定的 workspaceId。 */
  private async resolveRootInfo(rootPath: string): Promise<WorkspaceInfo> {
    const resolvedRoot = resolve(rootPath)
    const info = await stat(resolvedRoot).catch(() => null)
    if (!info || !info.isDirectory()) throw new AppError('FILE_NOT_FOUND', '工作区目录不存在。')
    const realRoot = await assertRealPathInside(dirname(resolvedRoot), resolvedRoot)
    const key = this.rootKey(realRoot)
    let workspaceId = this.rootIds.get(key)
    const known = this.roots.find((root) => samePath(root.rootPath, realRoot))
    if (!workspaceId) {
      workspaceId = known?.workspaceId ?? newId('ws')
      this.rootIds.set(key, workspaceId)
    }
    return { workspaceId, rootPath: realRoot, name: basename(realRoot) || realRoot }
  }

  private rootKey(rootPath: string): string {
    return process.platform === 'win32' ? rootPath.toLowerCase() : rootPath
  }

  private async restartWatcher(): Promise<void> {
    await this.stopWatcher()
    if (this.roots.length) await this.startWatcher()
  }

  /** 扫描指定工作目录（默认当前活动目录）并返回供文件侧栏展示的目录树。 */
  async tree(workspaceId?: string | null): Promise<WorkspaceTree> {
    const workspace = this.requireRoot(workspaceId)
    let count = 0
    const walk = async (absDir: string, relDir: string, depth: number): Promise<FileNode[]> => {
      if (depth > MAX_TREE_DEPTH || count > MAX_TREE_ENTRIES) return []
      let entries: Dirent[]
      try {
        entries = await readdir(absDir, { withFileTypes: true })
      } catch {
        return []
      }
      const nodes: FileNode[] = []
      for (const entry of entries) {
        if (count > MAX_TREE_ENTRIES) break
        if (entry.name.startsWith('.') && entry.isDirectory()) continue
        if (IGNORED_DIRS.has(entry.name)) continue
        const abs = join(absDir, entry.name)
        const rel = relDir ? `${relDir}/${entry.name}` : entry.name
        if (entry.isDirectory()) {
          const children = await walk(abs, rel, depth + 1)
          nodes.push({
            name: entry.name,
            relativePath: rel,
            kind: 'directory',
            children,
            childCount: children.length
          })
          count += 1
        } else if (entry.isFile()) {
          const info = await stat(abs).catch(() => null)
          if (!info || info.size > MAX_FILE_BYTES) continue
          nodes.push({
            name: entry.name,
            relativePath: rel,
            kind: 'file',
            ext: extname(entry.name).replace('.', '').toLowerCase(),
            size: info.size,
            updatedAt: info.mtimeMs
          })
          count += 1
        }
      }
      nodes.sort((a, b) => {
        if (a.kind !== b.kind) return a.kind === 'directory' ? -1 : 1
        return a.name.localeCompare(b.name, 'zh-Hans-CN')
      })
      return nodes
    }

    const children = await walk(workspace.rootPath, '', 0)
    return {
      workspaceId: workspace.workspaceId,
      root: {
        name: workspace.name,
        relativePath: '',
        kind: 'directory',
        children,
        childCount: children.length
      },
      generatedAt: Date.now()
    }
  }

  /** 扫描全部工作目录，供文件侧栏按目录分组展示。 */
  async allTrees(): Promise<{
    roots: Array<{ workspace: WorkspaceInfo; tree: WorkspaceTree }>
    activeId: string | null
  }> {
    const roots: Array<{ workspace: WorkspaceInfo; tree: WorkspaceTree }> = []
    for (const root of this.roots) {
      roots.push({ workspace: root, tree: await this.tree(root.workspaceId) })
    }
    return { roots, activeId: this.activeId }
  }

  /** 展平为 Agent 可用的文件清单（仅文本文件） */
  async listTextFiles(workspaceId?: string | null): Promise<Array<{ relativePath: string; name: string; size: number }>> {
    const tree = await this.tree(workspaceId)
    const result: Array<{ relativePath: string; name: string; size: number }> = []
    const walk = (node: FileNode): void => {
      if (node.kind === 'file') {
        if (TEXT_EXTENSIONS.has(`.${node.ext ?? ''}`)) {
          result.push({ relativePath: node.relativePath, name: node.name, size: node.size ?? 0 })
        }
        return
      }
      node.children?.forEach(walk)
    }
    walk(tree.root)
    return result
  }

  /** 在工作区路径约束下读取指定文本文件。 */
  async readText(relativePath: string, workspaceId?: string | null): Promise<ReadTextResultLite> {
    const workspace = this.requireRoot(workspaceId)
    const abs = await this.resolveExisting(relativePath, workspaceId)
    if (!isPathInside(workspace.rootPath, abs)) throw new AppError('OUT_OF_SCOPE')
    return readTextDocument(abs)
  }

  /** 在指定工作目录新建文件并返回规范化的相对路径。 */
  async createFile(relativePath: string, content = '', workspaceId?: string | null): Promise<string> {
    const workspace = this.requireRoot(workspaceId)
    const abs = resolveInside(workspace.rootPath, relativePath)
    await assertRealPathInside(workspace.rootPath, dirname(abs))
    if (!TEXT_EXTENSIONS.has(extname(abs).toLowerCase())) {
      throw new AppError('INVALID_INPUT', '只支持创建 Markdown 或纯文本文件。')
    }
    try {
      await mkdir(dirname(abs), { recursive: true })
      await writeFile(abs, content, { encoding: 'utf8', flag: 'wx' })
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === 'EEXIST') {
        throw new AppError('FILE_EXISTS', '同名文件已存在，请更换名称。')
      }
      throw new AppError('SAVE_FAILED', '创建文件失败。')
    }
    return toPosix(relative(workspace.rootPath, abs))
  }

  /** 读取工作区内的图片为 data URL，供文件树与编辑器预览使用 */
  async imagePreview(relativePath: string, workspaceId?: string | null): Promise<ImagePreviewData> {
    const workspace = this.requireRoot(workspaceId)
    const abs = await this.resolveExisting(relativePath, workspaceId)
    if (!isPathInside(workspace.rootPath, abs)) throw new AppError('OUT_OF_SCOPE', '图片不在工作区内。')
    const mime = IMAGE_MIME[extname(abs).toLowerCase()]
    if (!mime) throw new AppError('INVALID_INPUT', '不是支持的图片格式。')
    const info = await stat(abs)
    if (!info.isFile()) throw new AppError('FILE_NOT_FOUND', '图片不存在。')
    if (info.size > MAX_PREVIEW_BYTES) throw new AppError('INVALID_INPUT', '图片超过 24MB，无法预览。')
    const buffer = await readFile(abs)
    return {
      dataUrl: `data:${mime};base64,${buffer.toString('base64')}`,
      name: basename(abs),
      mime,
      size: info.size
    }
  }

  /** 在指定工作目录创建目录。 */
  async createFolder(relativePath: string, workspaceId?: string | null): Promise<void> {
    const workspace = this.requireRoot(workspaceId)
    const abs = resolveInside(workspace.rootPath, relativePath)
    await assertRealPathInside(workspace.rootPath, dirname(abs))
    await mkdir(abs, { recursive: true })
  }

  /** 在指定工作目录内重命名或移动目标，并返回新的相对路径。 */
  async rename(from: string, to: string, workspaceId?: string | null): Promise<FileOperationResult> {
    const workspace = this.requireRoot(workspaceId)
    const absFrom = await this.resolveExisting(from, workspaceId)
    const absTo = resolveInside(workspace.rootPath, to)
    if (await pathExists(absTo)) throw new AppError('FILE_EXISTS', '目标名称已存在。')
    const info = await stat(absFrom)
    // 目录不能被移动到自己或自己的子目录里，否则会把整棵树搬进自身
    if (info.isDirectory() && isPathInside(absFrom, dirname(absTo))) {
      throw new AppError('INVALID_INPUT', '不能把目录移动到它自己或它的子目录中。')
    }
    await assertRealPathInside(workspace.rootPath, dirname(absTo))
    try {
      await renameFs(absFrom, absTo)
    } catch (error) {
      throw new AppError('SAVE_FAILED', '重命名失败，目标文件可能被占用。', {
        details: error instanceof Error ? error.message : String(error)
      })
    }
    return { ok: true, relativePath: toPosix(relative(workspace.rootPath, absTo)) }
  }

  /**
   * 把文件或目录移动到工作区内的另一个目录下。
   * 拖放排序在文件面板完成，这里只接受“目标目录”，文件名保持不变。
   */
  async move(from: string, toDir: string, workspaceId?: string | null): Promise<FileOperationResult> {
    const workspace = this.requireRoot(workspaceId)
    const absFrom = await this.resolveExisting(from, workspaceId)
    const dirRel = toDir.replace(/^\/+|\/+$/g, '')
    const absDir = dirRel ? await this.resolveExisting(dirRel, workspaceId) : workspace.rootPath
    const dirInfo = await stat(absDir).catch(() => null)
    if (!dirInfo?.isDirectory()) throw new AppError('INVALID_INPUT', '目标不是目录。')
    if (isPathInside(absFrom, absDir)) {
      throw new AppError('INVALID_INPUT', '不能把文件或目录移动到它自己内部。')
    }
    const target = join(absDir, basename(absFrom))
    // 已经在目标目录里，直接返回，避免误报“同名文件已存在”
    if (target === absFrom) {
      return { ok: true, relativePath: toPosix(relative(workspace.rootPath, absFrom)) }
    }
    if (await pathExists(target)) {
      throw new AppError('FILE_EXISTS', '目标目录下已有同名文件或文件夹。')
    }
    await assertRealPathInside(workspace.rootPath, absDir)
    try {
      await renameFs(absFrom, target)
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code
      if (code === 'EXDEV') {
        throw new AppError('SAVE_FAILED', '跨磁盘移动暂不支持，请先复制文件再删除原文件。')
      }
      throw new AppError('SAVE_FAILED', '移动失败，目标文件可能被占用。', {
        details: error instanceof Error ? error.message : String(error)
      })
    }
    return { ok: true, relativePath: toPosix(relative(workspace.rootPath, target)) }
  }

  /**
   * 优先系统回收站；不可用时复制到应用恢复区再删除，绝不静默永久删除。
   * workspaceId 同时用于选定目标目录与确认它仍然存在。
   */
  async remove(relativePath: string, workspaceId?: string | null): Promise<FileOperationResult> {
    this.requireRoot(workspaceId)
    const abs = await this.resolveExisting(relativePath, workspaceId)
    const info = await stat(abs)
    if (info.isDirectory()) {
      return this.removeDirectory(abs, relativePath)
    }
    try {
      await shell.trashItem(abs)
      return { ok: true, trashed: true }
    } catch (error) {
      logger.warn('workspace', '系统回收站不可用，改用应用恢复区', {
        message: error instanceof Error ? error.message : String(error)
      })
      const ticket = await this.copyToRecovery(abs, relativePath)
      await unlink(abs)
      return { ok: true, trashed: false, message: `已移入应用恢复区（${ticket}）` }
    }
  }

  private async removeDirectory(abs: string, relativePath: string): Promise<FileOperationResult> {
    try {
      await shell.trashItem(abs)
      return { ok: true, trashed: true }
    } catch {
      // 目录不递归复制，避免把大体积二进制写入恢复区
      await rmdir(abs).catch(() => undefined)
      if (await pathExists(abs)) {
        throw new AppError('SAVE_FAILED', '目录无法删除（可能非空或没有回收站可用）。')
      }
      return { ok: true, trashed: false, message: `已删除空目录 ${relativePath}` }
    }
  }

  private async copyToRecovery(abs: string, relativePath: string): Promise<string> {
    const ticket = newId('del')
    const dir = join(appPaths().recoveryDir, ticket)
    await mkdir(dir, { recursive: true })
    const target = join(dir, basename(abs))
    await copyFile(abs, target)
    const meta = {
      ticket,
      relativePath,
      originalName: basename(abs),
      deletedAt: Date.now(),
      contentPath: target
    }
    const { writeFile } = await import('node:fs/promises')
    await writeFile(join(dir, 'meta.json'), JSON.stringify(meta, null, 2), 'utf8')
    return ticket
  }

  /** 恢复被 move 到恢复区的文件；目标存在则拒绝覆盖 */
  async restoreFromRecovery(
    ticket: string,
    relativePath?: string,
    workspaceId?: string | null
  ): Promise<string> {
    const workspace = this.requireRoot(workspaceId)
    const dir = join(appPaths().recoveryDir, ticket)
    const metaRaw = await readFile(join(dir, 'meta.json'), 'utf8').catch(() => null)
    if (!metaRaw) throw new AppError('FILE_NOT_FOUND', '恢复记录不存在。')
    const meta = JSON.parse(metaRaw) as { relativePath: string; contentPath: string }
    const targetRel = relativePath ?? meta.relativePath
    const abs = resolveInside(workspace.rootPath, targetRel)
    if (await pathExists(abs)) throw new AppError('RECOVERY_CONFLICT', '原位置已有同名文件，请选择新的名称。')
    await mkdir(dirname(abs), { recursive: true })
    await copyFile(meta.contentPath, abs)
    return toPosix(relative(workspace.rootPath, abs))
  }

  /**
   * 在可搜索文本中查找匹配，返回有上限的行级结果。
   * 指定 workspaceId 时只搜该目录，否则遍历全部工作目录，命中项带上所属目录。
   */
  async search(query: string, limit = 40, workspaceId?: string | null): Promise<WorkspaceSearchHit[]> {
    const trimmed = query.trim()
    if (!trimmed) return []
    const targets = workspaceId ? [this.requireRoot(workspaceId)] : this.roots
    const hits: WorkspaceSearchHit[] = []
    const needle = trimmed.toLowerCase()
    for (const root of targets) {
      if (hits.length >= limit) break
      const files = await this.listTextFiles(root.workspaceId)
      for (const file of files.slice(0, MAX_SEARCH_FILES)) {
        if (hits.length >= limit) break
        if (file.size > MAX_SEARCH_BYTES) continue
        const abs = resolveInside(root.rootPath, file.relativePath)
        const content = await readFile(abs, 'utf8').catch(() => null)
        if (!content) continue
        const lines = content.split(/\r?\n/)
        for (let i = 0; i < lines.length; i += 1) {
          const index = lines[i].toLowerCase().indexOf(needle)
          if (index === -1) continue
          hits.push({
            relativePath: file.relativePath,
            title: file.relativePath.split('/').pop() ?? file.relativePath,
            line: i + 1,
            excerpt: lines[i].trim().slice(0, 180),
            workspaceId: root.workspaceId
          })
          if (hits.length >= limit) break
        }
      }
    }
    return hits
  }

  /** 在系统文件管理器中显示工作区内的指定条目。 */
  async reveal(relativePath: string, workspaceId?: string | null): Promise<void> {
    const abs = await this.resolveExisting(relativePath, workspaceId)
    shell.showItemInFolder(abs)
  }

  /** 用系统文件管理器打开目录本身；空串表示对应工作目录的根目录。 */
  async openFolder(relativePath: string, workspaceId?: string | null): Promise<void> {
    const workspace = this.requireRoot(workspaceId)
    const abs = relativePath ? await this.resolveExisting(relativePath, workspaceId) : workspace.rootPath
    const info = await stat(abs).catch(() => null)
    if (!info?.isDirectory()) throw new AppError('INVALID_INPUT', '目标不是目录。')
    const failure = await shell.openPath(abs)
    if (failure) throw new AppError('FILE_NOT_FOUND', failure)
  }

  /** 将工作区相对路径解析为已存在、仍属于对应工作目录的绝对路径。 */
  async resolveExisting(relativePath: string, workspaceId?: string | null): Promise<string> {
    const workspace = this.requireRoot(workspaceId)
    const abs = resolveInside(workspace.rootPath, relativePath)
    if (!(await pathExists(abs))) throw new AppError('FILE_NOT_FOUND', `找不到文件：${relativePath}`)
    const real = await assertRealPathInside(workspace.rootPath, abs)
    return real
  }

  /** 判断打开中的文件是否被外部修改，供文档服务调用 */
  async currentDiskFingerprint(absPath: string): Promise<string | null> {
    const exists = await pathExists(absPath)
    if (!exists) return null
    const result = await readTextDocument(absPath).catch(() => null)
    return result?.fingerprint ?? null
  }

  /** 监听全部工作目录；事件按路径归属到对应目录后广播。 */
  private async startWatcher(): Promise<void> {
    const roots = this.roots.map((root) => root.rootPath)
    if (!roots.length) return
    this.watcher = chokidar.watch(roots, {
      ignored: (path: string) => {
        const name = basename(path)
        return IGNORED_DIRS.has(name) || (name.startsWith('.') && name !== '.github')
      },
      ignoreInitial: true,
      depth: MAX_TREE_DEPTH,
      awaitWriteFinish: { stabilityThreshold: 180, pollInterval: 60 }
    })
    const emit = (reason: WorkspaceChangeEvent['reason'], path: string): void => {
      const root = this.findRoot(path)
      if (!root) return
      const rel = toPosix(relative(root.rootPath, path))
      if (!rel || rel.startsWith('..')) return
      this.pendingEvent = { workspaceId: root.workspaceId, reason, relativePath: rel }
      if (this.changeTimer) clearTimeout(this.changeTimer)
      this.changeTimer = setTimeout(() => {
        this.changeTimer = null
        const event = this.pendingEvent
        this.pendingEvent = null
        if (event) this.onChange?.(event)
      }, 280)
    }
    this.watcher.on('add', (path) => emit('add', path))
    this.watcher.on('change', (path) => emit('change', path))
    this.watcher.on('unlink', (path) => emit('unlink', path))
    this.watcher.on('addDir', (path) => emit('addDir', path))
    this.watcher.on('unlinkDir', (path) => emit('unlinkDir', path))
    this.watcher.on('error', (error) => logger.warn('workspace', '文件监听异常', { message: String(error) }))
    this.onChange?.({
      workspaceId: this.getCurrent()?.workspaceId ?? '',
      reason: 'reset',
      relativePath: ''
    })
  }

  private async stopWatcher(): Promise<void> {
    if (this.changeTimer) clearTimeout(this.changeTimer)
    this.changeTimer = null
    this.pendingEvent = null
    const watcher = this.watcher
    this.watcher = null
    if (watcher) await watcher.close().catch(() => undefined)
  }

  /** 应用退出时清理资源 */
  async dispose(): Promise<void> {
    await this.stopWatcher()
  }
}

interface ReadTextResultLite {
  text: string
  hasBom: boolean
  eol: 'lf' | 'crlf' | 'mixed'
  fingerprint: string
  size: number
}
