/**
 * IPC 路由：所有通道都在此处校验调用来源与参数，并把异常收敛为可序列化错误。
 * Renderer 不获得任何通用文件系统能力，只能调用此处白名单方法。
 */

import { isAbsolute, resolve } from 'node:path'
import { app, BrowserWindow, clipboard, ClipboardItem, dialog, ipcMain, shell } from 'electron'
import { IPC } from '@shared/ipc'
import type { NewDocumentInput, StyleProfileInput } from '@shared/ipc'
import type {
  AddSourceInput,
  AppInfo,
  ClarificationAnswer,
  ExportPdfInput,
  PandocConvertInput,
  PartialSettings,
  PredictionRequestInput,
  ProviderInput,
  StartTaskInput
} from '@shared/types'
import { AppError, toErrorInfo } from '@shared/errors'
import { isMdFileIconId } from '@shared/fileIcon'
import { applyMdFileIcon } from '../app/fileIcon'
import { pathExists } from '../utils/fs'
import { appPaths, configureCacheDir, configureDemoWorkspace, resolveDemoWorkspacePath } from '../utils/paths'
import { migrateDemoWorkspace } from '../app/demo'
import type { UpdateService } from '../app/updates'
import type { SettingsStore } from '../settings/store'
import type { SecretService } from '../secrets/service'
import type { ProviderService } from '../providers/service'
import type { WorkspaceService } from '../workspace/service'
import type { DocumentService } from '../documents/service'
import type { EditorBridge } from '../bridge'
import type { ChangeService } from '../changes/service'
import type { AgentController } from '../agent/controller'
import type { AttachmentService } from '../attachments/service'
import type { ReferenceService } from '../references/service'
import type { StyleService } from '../styles/service'
import type { PredictionService } from '../prediction/service'
import type { ThemeService } from '../themes/service'
import type { ExportService } from '../exports/service'
import type { MediaService } from '../media'
import type { WebService } from '../agent/web'
import { WEB_SECRET_REF } from '../agent/web'
import { logger } from '../utils/logger'

/** 为 IPC 注册注入当前主窗口、主进程服务及生命周期回调。 */
export interface IpcContext {
  /** 提供当前主窗口，供 IPC 请求来源校验与事件发送使用。 */
  window: BrowserWindow
  settings: SettingsStore
  updates: UpdateService
  installUpdate(): Promise<void>
  /** 仅主进程可用的密钥服务，用于报告加密后端状态。 */
  secrets: SecretService
  providers: ProviderService
  workspace: WorkspaceService
  documents: DocumentService
  bridge: EditorBridge
  changes: ChangeService
  agent: AgentController
  attachments: AttachmentService
  references: ReferenceService
  styles: StyleService
  prediction: PredictionService
  themes: ThemeService
  exports: ExportService
  /** 文稿图片解析和导出资源服务。 */
  media: MediaService
  /** 联网检索与网页抓取服务。 */
  web: WebService
  /** 关闭窗口与托盘：由主进程注入，避免 IPC 层直接持有窗口生命周期状态 */
  lifecycle: {
    resolveClose(action: 'tray' | 'quit', remember: boolean): Promise<void>
    persistOpenFiles(): Promise<void>
    /** 渲染进程已就绪，可以投递排队中的外部打开文稿 */
    rendererReady(): void
  }
}

const MAX_TEXT_LENGTH = 20 * 1024 * 1024

function fail(code: AppError['code'], message: string): { __appError: ReturnType<AppError['toInfo']> } {
  return { __appError: { code, message, retryable: false } }
}

/** 注册桌面 IPC 处理器，将经过来源和参数校验的请求分派给对应服务。 */
export function registerIpc(context: IpcContext): void {
  const { window } = context

  const broadcast = (channel: string, payload: unknown): void => {
    if (!window.isDestroyed()) window.webContents.send(channel, payload)
  }

  const trusted = (event: Electron.IpcMainInvokeEvent | Electron.IpcMainEvent): boolean =>
    BrowserWindow.fromWebContents(event.sender) === window

  const handle = <T>(channel: string, fn: (...args: any[]) => Promise<T> | T): void => {
    ipcMain.handle(channel, async (event, ...args) => {
      if (!trusted(event)) return fail('OUT_OF_SCOPE', '调用来源不可信。')
      try {
        return await fn(...args)
      } catch (error) {
        const info = toErrorInfo(error)
        if (info.code !== 'CANCELLED' && info.code !== 'PREDICTION_STALE') {
          logger.warn('ipc', `通道 ${channel} 失败`, { code: info.code })
        }
        return { __appError: info }
      }
    })
  }

  const asString = (value: unknown, name: string): string => {
    if (typeof value !== 'string' || !value) throw new AppError('INVALID_INPUT', `${name} 不合法。`)
    return value
  }

  const asRecord = (value: unknown, name: string): Record<string, unknown> => {
    if (!value || typeof value !== 'object' || Array.isArray(value))
      throw new AppError('INVALID_INPUT', `${name} 不合法。`)
    return value as Record<string, unknown>
  }

  const allowDocumentPath = (path: string): boolean => {
    // 用户已授权的范围：任意一个已显示的工作目录，或最近打开过的文件
    if (context.workspace.findRoot(path)) return true
    return context.settings.get().recentFiles.some((entry) => samePath(entry.path, path))
  }

  /* ------------------------------- app ------------------------------- */

  handle<AppInfo>(IPC.app.info, async () => {
    const current = context.workspace.getCurrent()
    const pandoc = await context.exports.pandocStatus()
    const demoExists = await pathExists(appPaths().demoWorkspace)
    return {
      version: app.getVersion(),
      electron: process.versions.electron,
      chrome: process.versions.chrome,
      node: process.versions.node,
      platform: process.platform,
      userDataPath: appPaths().userData,
      workspace: current,
      safeStorage: { available: context.secrets.isEncryptionAvailable(), backend: context.secrets.backend() },
      pandoc,
      demoWorkspacePath: demoExists ? appPaths().demoWorkspace : null
    }
  })

  handle(IPC.update.state, () => context.updates.snapshot)
  handle(IPC.update.check, () => context.updates.check())
  handle(IPC.update.download, () => context.updates.download())
  handle(IPC.update.install, () => context.installUpdate())

  handle<void>(IPC.app.openExternal, async (url) => {
    const value = asString(url, '链接')
    if (!/^(https?:\/\/|mailto:)/i.test(value))
      throw new AppError('INVALID_INPUT', '只允许打开 http/https/mailto 链接。')
    await shell.openExternal(value)
  })

  handle<void>(IPC.app.windowControl, async (action) => {
    const value = asString(action, '窗口操作')
    if (value === 'minimize') window.minimize()
    else if (value === 'maximize') {
      if (window.isMaximized()) window.unmaximize()
      else window.maximize()
    } else if (value === 'close') window.close()
  })

  handle<void>(IPC.app.openUserData, async () => {
    await shell.openPath(appPaths().userData)
  })

  handle(IPC.app.chooseDirectory, async (title) => {
    const result = await dialog.showOpenDialog(window, {
      title: typeof title === 'string' && title ? title : '选择目录',
      properties: ['openDirectory', 'createDirectory']
    })
    return result.canceled ? null : (result.filePaths[0] ?? null)
  })

  handle(IPC.app.readClipboardText, async () => clipboard.readText())

  handle(IPC.app.writeClipboardText, async (text) => {
    await clipboard.writeText(asString(text, '剪贴板文本'))
  })

  // 复制渲染态表格：同时写入 HTML 与纯文本回退，粘贴到富文本编辑器仍保留原样式
  handle(IPC.app.writeClipboardRich, async (html, text) => {
    await clipboard.write([
      new ClipboardItem({
        'text/html': asString(html, '剪贴板 HTML'),
        'text/plain': typeof text === 'string' ? text : ''
      })
    ])
  })

  // 复制正文/预览里的图片：主进程负责把地址读成位图，渲染端不接触磁盘
  handle(IPC.app.writeClipboardImage, async (src) => {
    const image = await context.media.imageForClipboard(asString(src, '图片地址'))
    // 统一转成 PNG 再写剪贴板：webp/avif 等格式系统剪贴板未必认得
    const png = image.toPNG()
    await clipboard.write([new ClipboardItem({ 'image/png': new Blob([png], { type: 'image/png' }) })])
  })

  handle(IPC.app.resolveClose, async (action, remember) => {
    const choice = action === 'tray' ? 'tray' : 'quit'
    await context.lifecycle.resolveClose(choice, Boolean(remember))
  })

  // 换资源管理器里的 .md 图标：只动本程序自己的文件关联，结果文案直接回给界面
  handle(IPC.app.applyFileIcon, async (id) => {
    if (!isMdFileIconId(id)) throw new AppError('INVALID_INPUT', '未知的文稿图标。')
    return applyMdFileIcon(id)
  })

  // 渲染进程订阅完事件后才会发这条消息：此前排队的「双击打开」文稿在此刻补发
  ipcMain.on(IPC.app.rendererReady, (event) => {
    if (!trusted(event)) return
    context.lifecycle.rendererReady()
  })

  /* ----------------------------- documents ---------------------------- */

  handle(IPC.documents.openDialog, async () => {
    const opened = await context.documents.openDialog(window)
    if (opened.length) await context.lifecycle.persistOpenFiles()
    return opened
  })

  handle(IPC.documents.openPath, async (path) => {
    const raw = asString(path, '文件路径')
    const current = context.workspace.getCurrent()
    const absolute = isAbsolute(raw) ? resolve(raw) : current ? resolve(current.rootPath, raw) : resolve(raw)
    if (!allowDocumentPath(absolute))
      throw new AppError('OUT_OF_SCOPE', '只能打开工作区内或最近打开过的文件。')
    const snapshot = await context.documents.openPath(absolute, true)
    await context.lifecycle.persistOpenFiles()
    return snapshot
  })

  // 用户把文件拖到标签栏属于显式授权，可以打开工作区外的文稿；
  // 扩展名、是否存在、文件大小仍由 DocumentService.readTextDocument 统一校验。
  handle(IPC.documents.openDropped, async (path) => {
    const raw = asString(path, '文件路径')
    if (!isAbsolute(raw)) throw new AppError('INVALID_INPUT', '拖入的文件路径无效。')
    const snapshot = await context.documents.openPath(resolve(raw), true)
    await context.lifecycle.persistOpenFiles()
    return snapshot
  })

  handle(IPC.documents.newDocument, async (input) =>
    context.documents.newDocument((input ?? {}) as NewDocumentInput)
  )

  handle(IPC.documents.snapshot, async (documentId) =>
    context.documents.snapshot(asString(documentId, '文档 ID'))
  )

  handle(IPC.documents.update, async (documentId, text, baseRevision) => {
    if (typeof text !== 'string' || text.length > MAX_TEXT_LENGTH)
      throw new AppError('INVALID_INPUT', '文本内容不合法。')
    if (typeof baseRevision !== 'number') throw new AppError('INVALID_INPUT', '版本号不合法。')
    return context.documents.update(asString(documentId, '文档 ID'), text, baseRevision)
  })

  handle(IPC.documents.save, async (documentId, expectedRevision) =>
    context.documents.save(asString(documentId, '文档 ID'), Number(expectedRevision))
  )

  handle(IPC.documents.saveAs, async (documentId) => {
    const result = await context.documents.saveAs(asString(documentId, '文档 ID'))
    if (result) await context.lifecycle.persistOpenFiles()
    return result
  })

  handle(IPC.documents.close, async (documentId) => {
    await context.documents.close(asString(documentId, '文档 ID'))
    await context.lifecycle.persistOpenFiles()
  })

  handle(IPC.documents.listOpen, async () => context.documents.listOpen())
  handle(IPC.documents.reorderOpen, async (ids) => {
    if (!Array.isArray(ids) || !ids.every((id) => typeof id === 'string')) {
      throw new AppError('INVALID_INPUT', '无效的文稿 ID 列表。')
    }
    context.documents.reorderOpen(ids)
    await context.lifecycle.persistOpenFiles()
  })

  handle(IPC.documents.recent, async () => context.documents.recent())

  handle(IPC.documents.resolveConflict, async (documentId, choice) => {
    const value = asString(choice, '处理方式')
    if (!['reload', 'overwrite', 'saveAs'].includes(value)) throw new AppError('INVALID_INPUT')
    return context.documents.resolveConflict(
      asString(documentId, '文档 ID'),
      value as 'reload' | 'overwrite' | 'saveAs'
    )
  })

  handle(IPC.documents.recoveryList, async () => context.documents.recoveryList())
  handle(IPC.documents.recoveryRestore, async (documentId) =>
    context.documents.recoveryRestore(asString(documentId, '文档 ID'))
  )
  handle(IPC.documents.recoveryDiscard, async (documentId) =>
    context.documents.recoveryDiscard(asString(documentId, '文档 ID'))
  )

  handle(IPC.documents.inlineImages, async (documentId, urls) => {
    const list = Array.isArray(urls)
      ? urls.filter((item): item is string => typeof item === 'string').slice(0, 100)
      : []
    return context.media.inlineImages(asString(documentId, '文档 ID'), list)
  })

  handle(IPC.documents.pickImage, async (documentId) =>
    context.documents.pickImage(asString(documentId, '文档 ID'))
  )

  handle(IPC.documents.pickImageData, async () => context.documents.pickImageData())

  handle(IPC.documents.saveImage, async (documentId, name, _mime, bytes) => {
    if (!(bytes instanceof ArrayBuffer)) throw new AppError('INVALID_INPUT', '图片数据格式不正确。')
    if (bytes.byteLength > 12 * 1024 * 1024) throw new AppError('INVALID_INPUT', '图片超过 12MB 限制。')
    return context.documents.saveImage(
      documentId ? asString(documentId, '文档 ID') : null,
      asString(name, '文件名'),
      bytes
    )
  })

  /* ----------------------------- workspace ---------------------------- */

  /** 记录当前显示的工作目录列表，供下次启动恢复 */
  async function persistWorkspaceRoots(): Promise<void> {
    const roots = context.workspace.listRoots().map((root) => root.rootPath)
    await context.settings.setWorkspaceRoots(roots, context.workspace.getCurrent()?.rootPath ?? '')
  }

  handle(IPC.workspace.current, async () => context.workspace.getCurrent())
  handle(IPC.workspace.roots, async () => context.workspace.listRoots())

  handle(IPC.workspace.openDialog, async () => {
    const result = await dialog.showOpenDialog(window, {
      title: '打开工作区',
      properties: ['openDirectory', 'createDirectory']
    })
    if (result.canceled || !result.filePaths[0]) return null
    return openWorkspace(result.filePaths[0])
  })

  handle(IPC.workspace.addDialog, async () => {
    const result = await dialog.showOpenDialog(window, {
      title: '添加工作目录',
      properties: ['openDirectory', 'createDirectory']
    })
    if (result.canceled || !result.filePaths[0]) return null
    return addRoot(result.filePaths[0])
  })

  handle(IPC.workspace.addRoot, async (path) => {
    const value = asString(path, '工作目录路径')
    if (!isAbsolute(value)) throw new AppError('INVALID_INPUT', '请提供目录的绝对路径。')
    return addRoot(value)
  })

  handle(IPC.workspace.removeRoot, async (workspaceId) => {
    const roots = await context.workspace.removeRoot(asString(workspaceId, '工作目录标识'))
    await persistWorkspaceRoots()
    broadcast(IPC.events.workspaceChanged, {
      workspaceId: context.workspace.getCurrent()?.workspaceId ?? '',
      reason: 'reset',
      relativePath: ''
    })
    return roots
  })

  handle(IPC.workspace.activateRoot, async (workspaceId) => {
    const info = context.workspace.activateRoot(asString(workspaceId, '工作目录标识'))
    if (info) await persistWorkspaceRoots()
    return info
  })

  handle(IPC.workspace.openPath, async (path) => {
    const value = asString(path, '工作区路径')
    const allowed = context.settings.get().recentWorkspaces.some((item) => samePath(item, value))
    if (!allowed) throw new AppError('OUT_OF_SCOPE', '请通过目录选择器打开新的工作区。')
    return openWorkspace(value)
  })

  async function openWorkspace(path: string) {
    const info = await context.workspace.open(path)
    await context.settings.rememberWorkspace(info.rootPath)
    await persistWorkspaceRoots()
    broadcast(IPC.events.workspaceChanged, {
      workspaceId: info.workspaceId,
      reason: 'reset',
      relativePath: ''
    })
    broadcast(IPC.events.settingsChanged, context.settings.get())
    return info
  }

  async function addRoot(path: string) {
    const info = await context.workspace.addRoot(path)
    context.workspace.activateRoot(info.workspaceId)
    await context.settings.rememberWorkspace(info.rootPath)
    await persistWorkspaceRoots()
    broadcast(IPC.events.workspaceChanged, {
      workspaceId: info.workspaceId,
      reason: 'reset',
      relativePath: ''
    })
    broadcast(IPC.events.settingsChanged, context.settings.get())
    return info
  }

  handle(IPC.workspace.tree, async () => {
    if (!context.workspace.listRoots().length) return null
    return context.workspace.allTrees()
  })

  handle(IPC.workspace.readFile, async (relativePath, workspaceId) =>
    context.workspace
      .readText(asString(relativePath, '相对路径'), typeof workspaceId === 'string' ? workspaceId : null)
      .then((result) => result.text)
  )

  handle(IPC.workspace.createFile, async (input) => {
    const data = asRecord(input, '创建参数')
    const relativePath = asString(data.relativePath, '相对路径')
    const content = typeof data.content === 'string' ? data.content : ''
    const workspaceId = typeof data.workspaceId === 'string' ? data.workspaceId : null
    const created = await context.workspace.createFile(relativePath, content, workspaceId)
    let document = null
    if (data.open !== false) {
      const owner = context.workspace.requireRoot(workspaceId)
      document = await context.documents.openPath(resolve(owner.rootPath, created), true)
    }
    return { relativePath: created, document }
  })

  handle(IPC.workspace.imagePreview, async (relativePath, workspaceId) =>
    context.workspace.imagePreview(
      asString(relativePath, '图片路径'),
      typeof workspaceId === 'string' ? workspaceId : null
    )
  )

  handle(IPC.workspace.createFolder, async (relativePath, workspaceId) =>
    context.workspace.createFolder(
      asString(relativePath, '相对路径'),
      typeof workspaceId === 'string' ? workspaceId : null
    )
  )

  handle(IPC.workspace.rename, async (from, to, workspaceId) => {
    const fromPath = asString(from, '原路径')
    const toPath = asString(to, '新路径')
    const ownerId = typeof workspaceId === 'string' ? workspaceId : null
    const result = await context.workspace.rename(fromPath, toPath, ownerId)
    await context.documents.handleRenamed(fromPath, toPath, ownerId ?? undefined)
    return result
  })

  handle(IPC.workspace.move, async (from, toDir, workspaceId) => {
    const fromPath = asString(from, '原路径')
    const targetDir = typeof toDir === 'string' ? toDir : ''
    const ownerId = typeof workspaceId === 'string' ? workspaceId : null
    const result = await context.workspace.move(fromPath, targetDir, ownerId)
    if (result.relativePath && result.relativePath !== fromPath) {
      await context.documents.handleRenamed(fromPath, result.relativePath, ownerId ?? undefined)
    }
    return result
  })

  handle(IPC.workspace.remove, async (relativePath, workspaceId) => {
    const value = asString(relativePath, '相对路径')
    const ownerId = typeof workspaceId === 'string' ? workspaceId : null
    const result = await context.workspace.remove(value, ownerId)
    await context.documents.handleWorkspaceEvent('unlink', value, ownerId ?? undefined)
    return result
  })

  handle(IPC.workspace.search, async (query, limit, workspaceId) =>
    context.workspace.search(
      asString(query, '关键词'),
      Number(limit) || 40,
      typeof workspaceId === 'string' ? workspaceId : null
    )
  )

  handle(IPC.workspace.reveal, async (relativePath, workspaceId) =>
    context.workspace.reveal(
      asString(relativePath, '相对路径'),
      typeof workspaceId === 'string' ? workspaceId : null
    )
  )

  handle(IPC.workspace.openFolder, async (relativePath, workspaceId) =>
    context.workspace.openFolder(
      typeof relativePath === 'string' ? relativePath : '',
      typeof workspaceId === 'string' ? workspaceId : null
    )
  )

  handle(IPC.workspace.recent, async () =>
    context.settings
      .get()
      .recentWorkspaces.map((path) => ({ path, title: path.split(/[\\/]/).pop() ?? path, openedAt: 0 }))
  )

  /* ------------------------------ settings ---------------------------- */

  handle(IPC.settings.get, async () => context.settings.get())
  handle(IPC.settings.update, async (patch) => {
    const data = (patch ?? {}) as PartialSettings
    // 示例文件区位置变更：先把旧目录里的文稿搬到新位置，再落设置，避免设置指向空目录
    const requestedDemoDir = data.storage?.demoWorkspaceDir
    let migration: { from: string; to: string; moved: number } | null = null
    if (typeof requestedDemoDir === 'string') {
      const from = appPaths().demoWorkspace
      const to = resolveDemoWorkspacePath(requestedDemoDir)
      if (!samePath(from, to)) migration = { from, to, moved: await migrateDemoWorkspace(from, to) }
    }
    const next = await context.settings.update(data)
    if (next.storage.cacheDir) configureCacheDir(next.storage.cacheDir)
    if (migration) {
      configureDemoWorkspace(next.storage.demoWorkspaceDir)
      await context.settings.relocateWorkspacePath(migration.from, migration.to)
      // 旧示例目录若正在显示，就地换成新路径，其余工作目录保持不变
      const shown = context.workspace.listRoots().some((root) => samePath(root.rootPath, migration.from))
      if (shown) {
        const info = await context.workspace.replaceRoot(migration.from, migration.to)
        await context.settings.rememberWorkspace(info.rootPath)
        await persistWorkspaceRoots()
        broadcast(IPC.events.workspaceChanged, {
          workspaceId: info.workspaceId,
          reason: 'reset',
          relativePath: ''
        })
      }
      await context.documents.relocateWorkspaceRoot(migration.from, migration.to)
      broadcast(IPC.events.toast, {
        message: migration.moved
          ? `示例文件区已迁移，共移动 ${migration.moved} 项内容`
          : '示例文件区位置已更新',
        tone: 'success'
      })
    }
    broadcast(IPC.events.settingsChanged, next)
    return next
  })
  handle(IPC.settings.reset, async () => {
    const next = await context.settings.reset()
    configureCacheDir('')
    // 只把运行时的示例文件区指回默认位置，不移动已有文稿，避免重置设置时丢文件
    configureDemoWorkspace('')
    broadcast(IPC.events.settingsChanged, next)
    return next
  })

  /* ----------------------------- providers ---------------------------- */

  handle(IPC.providers.list, async () => context.providers.list())
  handle(IPC.providers.save, async (input) => {
    const data = asRecord(input, '模型配置') as unknown as ProviderInput
    const saved = await context.providers.save(data)
    return saved
  })
  handle(IPC.providers.remove, async (providerId) =>
    context.providers.remove(asString(providerId, '配置 ID'))
  )
  handle(IPC.providers.test, async (providerId) => context.providers.test(asString(providerId, '配置 ID')))
  handle(IPC.providers.setDefault, async (providerId) =>
    context.providers.setDefault(asString(providerId, '配置 ID'))
  )

  /* -------------------------------- web ------------------------------- */

  handle(IPC.web.status, async () => context.web.status())
  handle(IPC.web.saveSecret, async (secret) => {
    const value = asString(secret, '搜索密钥').trim()
    if (!value) throw new AppError('INVALID_INPUT', '搜索密钥不能为空。')
    await context.secrets.set(WEB_SECRET_REF, value)
    return context.web.status()
  })
  handle(IPC.web.clearSecret, async () => {
    await context.secrets.delete(WEB_SECRET_REF)
    return context.web.status()
  })
  handle(IPC.web.test, async (query) => {
    const keyword = asString(query, '检索关键词').trim() || '今天的科技新闻'
    return context.web.search(keyword, { limit: 3 })
  })

  /* ------------------------------- agent ------------------------------ */

  handle(IPC.agent.history, async (documentId, offset) =>
    context.agent.listHistory(
      documentId === null ? null : asString(documentId, '文稿 ID'),
      Number.isSafeInteger(offset) && Number(offset) >= 0 ? Number(offset) : 0
    )
  )
  handle(IPC.agent.deleteHistory, async (documentId, ids) => {
    if (ids !== null && (!Array.isArray(ids) || !ids.every((id) => typeof id === 'string'))) {
      throw new AppError('INVALID_INPUT', '无效的任务 ID 列表。')
    }
    await context.agent.deleteHistory(documentId === null ? null : asString(documentId, '文稿 ID'), ids)
  })
  handle(IPC.agent.start, async (input) => context.agent.start(input as StartTaskInput))
  handle(IPC.agent.cancel, async (taskId) => context.agent.cancel(asString(taskId, '任务 ID')))
  handle(IPC.agent.answer, async (answer) => context.agent.answer(answer as ClarificationAnswer))
  handle(IPC.agent.snapshot, async (taskId) => context.agent.snapshot(asString(taskId, '任务 ID')))

  /* ------------------------------ changes ----------------------------- */

  handle(IPC.changes.review, async (changeSetId) => context.changes.review(asString(changeSetId, '提案 ID')))
  handle(IPC.changes.accept, async (changeSetId, digest, documentId) => {
    const id = asString(changeSetId, '提案 ID')
    const review = await context.changes.review(id)
    const result = await context.changes.accept(id, asString(digest, '提案摘要'))
    await context.agent.recordReview(
      review.changeSet.taskId,
      documentId === null || documentId === undefined ? documentId : asString(documentId, '文稿 ID'),
      result
    )
    return result
  })
  handle(IPC.changes.reject, async (changeSetId, documentId) => {
    const id = asString(changeSetId, '提案 ID')
    const review = await context.changes.review(id)
    await context.changes.reject(id)
    await context.agent.recordReview(
      review.changeSet.taskId,
      documentId === null || documentId === undefined ? documentId : asString(documentId, '文稿 ID'),
      null
    )
  })
  handle(IPC.changes.restore, async (transactionId) =>
    context.changes.restore(asString(transactionId, '事务 ID'))
  )
  handle(IPC.changes.list, async () => context.changes.list())

  /* ---------------------------- attachments --------------------------- */

  handle(IPC.attachments.addFromDialog, async () => context.attachments.addFromDialog())
  handle(IPC.attachments.addFromBytes, async (name, mime, bytes) => {
    if (!(bytes instanceof ArrayBuffer)) throw new AppError('INVALID_INPUT', '图片数据格式不正确。')
    if (bytes.byteLength > 12 * 1024 * 1024) throw new AppError('INVALID_INPUT', '图片超过 12MB 限制。')
    return context.attachments.addFromBytes(asString(name, '文件名'), String(mime ?? ''), bytes)
  })
  handle(IPC.attachments.list, async () => context.attachments.list())
  handle(IPC.attachments.remove, async (attachmentId) =>
    context.attachments.remove(asString(attachmentId, '附件 ID'))
  )

  handle(IPC.attachments.dataUrl, async (attachmentId) =>
    context.attachments.dataUrl(asString(attachmentId, '附件 ID'))
  )

  /* ---------------------------- references ---------------------------- */

  handle(IPC.references.add, async (input) => {
    const data = asRecord(input, '参考材料') as unknown as AddSourceInput
    if (data.kind === 'file' && data.path) {
      if (!context.workspace.findRoot(resolve(data.path))) {
        throw new AppError('OUT_OF_SCOPE', '工作区外的文件请使用“选择文件”按钮。')
      }
    }
    return context.references.add(data)
  })
  handle(IPC.references.addFileDialog, async () => context.references.addFileDialog())
  handle(IPC.references.addFromBytes, async (name, bytes) => {
    if (!(bytes instanceof ArrayBuffer)) throw new AppError('INVALID_INPUT', '文件数据格式不正确。')
    if (bytes.byteLength > 15 * 1024 * 1024) throw new AppError('INVALID_INPUT', '参考文件超过 15MB 限制。')
    return context.references.addFromBytes(asString(name, '文件名'), bytes)
  })
  handle(IPC.references.list, async () => context.references.list())
  handle(IPC.references.remove, async (sourceId) => context.references.remove(asString(sourceId, '来源 ID')))
  handle(IPC.references.preview, async (sourceId, offset) =>
    context.references.preview(
      asString(sourceId, '来源 ID'),
      typeof offset === 'number' && Number.isSafeInteger(offset) ? Math.max(0, offset) : 0
    )
  )
  handle(IPC.references.previewPdf, async (sourceId) =>
    context.references.previewPdf(asString(sourceId, '来源 ID'))
  )
  handle(IPC.references.setRoles, async (sourceId, roles) => {
    const value = Array.isArray(roles) ? roles : []
    const allowed = ['facts', 'data', 'writing_style', 'visual_style']
    if (!value.length || value.some((role) => !allowed.includes(String(role)))) {
      throw new AppError('INVALID_INPUT', '用途标签不合法。')
    }
    return context.references.setRoles(asString(sourceId, '来源 ID'), value as AddSourceInput['roles'])
  })

  /* ------------------------------- styles ----------------------------- */

  handle(IPC.styles.list, async () => context.styles.list())
  handle(IPC.styles.save, async (input) => context.styles.save(input as StyleProfileInput))
  handle(IPC.styles.remove, async (profileId) => context.styles.remove(asString(profileId, '风格 ID')))

  /* ----------------------------- prediction --------------------------- */

  handle(IPC.prediction.request, async (input) => context.prediction.request(input as PredictionRequestInput))
  handle(IPC.prediction.cancel, async (requestId) =>
    context.prediction.cancel(asString(requestId, '请求 ID'))
  )

  /* ------------------------------- themes ----------------------------- */

  handle(IPC.themes.list, async () => context.themes.list())
  handle(IPC.themes.activate, async (themeId) => context.themes.activate(asString(themeId, '主题 ID')))

  /* ------------------------------ exports ----------------------------- */

  handle(IPC.exports.saveHtml, async (html, suggestedName) => {
    if (typeof html !== 'string') throw new AppError('INVALID_INPUT', 'HTML 内容不合法。')
    return context.exports.saveHtml(html, String(suggestedName ?? '导出.html'))
  })
  handle(IPC.exports.saveMarkdown, async (text, suggestedName) => {
    if (typeof text !== 'string') throw new AppError('INVALID_INPUT', 'Markdown 内容不合法。')
    return context.exports.saveMarkdown(text, String(suggestedName ?? '导出.md'))
  })
  handle(IPC.exports.saveMarkdownBundle, async (documentId, text, suggestedName) => {
    if (typeof text !== 'string') throw new AppError('INVALID_INPUT', 'Markdown 内容不合法。')
    return context.exports.saveMarkdownBundle(
      asString(documentId, '文档 ID'),
      text,
      String(suggestedName ?? '导出.md')
    )
  })
  handle(IPC.exports.saveMarkdownInline, async (documentId, text, suggestedName) => {
    if (typeof text !== 'string') throw new AppError('INVALID_INPUT', 'Markdown 内容不合法。')
    return context.exports.saveMarkdownInline(
      asString(documentId, '文档 ID'),
      text,
      String(suggestedName ?? '导出.md')
    )
  })
  handle(IPC.exports.savePdf, async (input) => context.exports.savePdf(input as ExportPdfInput))
  handle(IPC.exports.pandocStatus, async () => context.exports.pandocStatus())
  handle(IPC.exports.pandocConvert, async (input) => {
    const result = await context.exports.pandocConvert(input as PandocConvertInput)
    if (result.ok && result.outputPath && (input as PandocConvertInput).direction === 'import') {
      // 导入后由主进程登记为最近文件并打开标签，避免渲染进程直接访问任意路径
      await context.documents.openPath(result.outputPath, true).catch(() => undefined)
    }
    return result
  })

  /* ------------------------------- bridge ----------------------------- */

  ipcMain.on(IPC.bridge.response, (event, response) => {
    if (!trusted(event)) return
    if (!response || typeof response !== 'object') return
    context.bridge.handleResponse(response as never)
  })

  logger.info('ipc', 'IPC 通道注册完成')
}

function samePath(a: string, b: string): boolean {
  const left = resolve(a)
  const right = resolve(b)
  return process.platform === 'win32' ? left.toLowerCase() === right.toLowerCase() : left === right
}

/** 暴露给主进程其他模块的广播辅助 */
export function createNotifier(context: IpcContext): {
  agent: (event: unknown) => void
  workspace: (payload: unknown) => void
  document: (payload: unknown) => void
  conflict: (payload: unknown) => void
  settings: (payload: unknown) => void
} {
  const send = (channel: string, payload: unknown): void => {
    if (!context.window.isDestroyed()) context.window.webContents.send(channel, payload)
  }
  return {
    agent: (event) => send(IPC.events.agent, event),
    workspace: (payload) => send(IPC.events.workspaceChanged, payload),
    document: (payload) => send(IPC.events.documentChanged, payload),
    conflict: (payload) => send(IPC.events.documentConflict, payload),
    settings: (payload) => send(IPC.events.settingsChanged, payload)
  }
}
