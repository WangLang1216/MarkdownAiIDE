/**
 * 应用设置的读写与迁移。
 * 全部为显式字段，未知字段在读取时被丢弃，避免旧版本残留污染。
 */

import { readFile } from 'node:fs/promises'
import { join, relative } from 'node:path'
import { appPaths } from '../utils/paths'
import { atomicWriteFile, isPathInside } from '../utils/fs'
import { logger } from '../utils/logger'
import { DEFAULT_MD_FILE_ICON, isMdFileIconId } from '@shared/fileIcon'
import type { AppSettings, PartialSettings, RecentEntry } from '@shared/types'

/** 定义首次启动、设置缺省及重置时使用的默认值。 */
export const DEFAULT_SETTINGS: AppSettings = {
  schemaVersion: 3,
  appearance: { themeMode: 'light' },
  fileIcon: { id: DEFAULT_MD_FILE_ICON },
  typography: {
    fontFamily: 'sans',
    fontSize: 14,
    lineHeight: 2.2,
    maxWidth: 740,
    docThemeId: 'default'
  },
  editor: {
    autosave: true,
    autosaveDelayMs: 1200,
    typewriter: false,
    showLineNumbers: true,
    loadRemoteImages: false,
    spellcheck: false
  },
  agent: {
    approvalMode: 'ask',
    maxRounds: 12,
    temperature: 0.3
  },
  web: {
    enabled: true,
    provider: 'tavily',
    endpoint: '',
    maxResults: 5,
    allowFetch: true,
    allowBrowser: true,
    maxCallsPerTask: 8
  },
  prediction: {
    enabled: true,
    auto: true,
    debounceMs: 800,
    maxPerMinute: 6,
    maxTokens: 120
  },
  export: {
    includeTheme: true,
    includeSources: true,
    pageSize: 'A4',
    marginMm: 18
  },
  storage: {
    assetsFolder: 'assets',
    cacheDir: '',
    demoWorkspaceDir: ''
  },
  appBehavior: {
    closeAction: 'ask',
    restoreSession: true,
    autoUpdate: true
  },
  openFiles: [],
  recentFiles: [],
  recentWorkspaces: [],
  workspaceRoots: [],
  activeWorkspaceRoot: ''
}

const clamp = (value: number, min: number, max: number, fallback: number): number =>
  Number.isFinite(value) ? Math.min(max, Math.max(min, value)) : fallback

/** 资源目录只允许文稿内的相对目录名，拒绝绝对路径与 `..`，避免写出授权目录 */
function sanitizeAssetsFolder(value: unknown): string {
  const raw =
    typeof value === 'string'
      ? value
          .trim()
          .replace(/\\/g, '/')
          .replace(/^\.?\/*/, '')
      : ''
  if (!raw) return 'assets'
  const segments = raw.split('/').filter(Boolean)
  if (!segments.length || segments.some((segment) => segment === '..' || segment === '.')) {
    return 'assets'
  }
  return segments.join('/').slice(0, 120)
}

/** 负责应用设置的加载、合并、持久化以及最近使用记录。 */
export class SettingsStore {
  private settings: AppSettings = structuredClone(DEFAULT_SETTINGS)
  private loaded = false
  private pendingWrite: Promise<void> = Promise.resolve()

  /** 从磁盘读取配置，与默认设置合并得到运行时值。 */
  async load(): Promise<AppSettings> {
    if (this.loaded) return this.settings
    try {
      const raw = await readFile(appPaths().settingsFile, 'utf8')
      const parsed = JSON.parse(raw) as Partial<AppSettings>
      this.settings = this.migrate(parsed)
    } catch {
      this.settings = structuredClone(DEFAULT_SETTINGS)
    }
    this.loaded = true
    return this.settings
  }

  /** 读取当前应用设置。 */
  get(): AppSettings {
    return this.settings
  }

  /** 合并局部设置并持久化更新后的配置。 */
  async update(patch: PartialSettings): Promise<AppSettings> {
    const next: AppSettings = {
      ...this.settings,
      appearance: { ...this.settings.appearance, ...patch.appearance },
      fileIcon: { ...this.settings.fileIcon, ...patch.fileIcon },
      typography: { ...this.settings.typography, ...patch.typography },
      editor: { ...this.settings.editor, ...patch.editor },
      agent: { ...this.settings.agent, ...patch.agent },
      web: { ...this.settings.web, ...patch.web },
      prediction: { ...this.settings.prediction, ...patch.prediction },
      export: { ...this.settings.export, ...patch.export },
      storage: { ...this.settings.storage, ...patch.storage },
      appBehavior: { ...this.settings.appBehavior, ...patch.appBehavior }
    }
    this.settings = this.normalize(next)
    await this.persist()
    return this.settings
  }

  /** 恢复默认配置并持久化。 */
  async reset(): Promise<AppSettings> {
    this.settings = {
      ...structuredClone(DEFAULT_SETTINGS),
      recentFiles: this.settings.recentFiles,
      recentWorkspaces: this.settings.recentWorkspaces
    }
    await this.persist()
    return this.settings
  }

  /** 更新最近打开文稿的记录与排列顺序。 */
  async rememberFile(path: string, title: string): Promise<void> {
    const entry: RecentEntry = { path, title, openedAt: Date.now() }
    const rest = this.settings.recentFiles.filter((item) => item.path !== path)
    this.settings.recentFiles = [entry, ...rest].slice(0, 12)
    await this.persist()
  }

  /** 更新最近打开工作区的路径列表。 */
  async rememberWorkspace(path: string): Promise<void> {
    const rest = this.settings.recentWorkspaces.filter((item) => item !== path)
    this.settings.recentWorkspaces = [path, ...rest].slice(0, 8)
    await this.persist()
  }

  /** 记录当前显示的工作目录列表与活动目录，供下次启动恢复 */
  async setWorkspaceRoots(roots: string[], active: string): Promise<void> {
    const next = roots.filter((path) => Boolean(path)).slice(0, 12)
    if (
      next.length === this.settings.workspaceRoots.length &&
      next.every((path, index) => path === this.settings.workspaceRoots[index]) &&
      active === this.settings.activeWorkspaceRoot
    ) {
      return
    }
    this.settings.workspaceRoots = next
    this.settings.activeWorkspaceRoot = active
    await this.persist()
  }

  /** 工作区根目录整体迁移后，把历史记录里的旧路径改写为新路径 */
  async relocateWorkspacePath(fromRoot: string, toRoot: string): Promise<void> {
    const rewrite = (path: string): string => {
      if (!path || !isPathInside(fromRoot, path)) return path
      const tail = relative(fromRoot, path)
      return tail ? join(toRoot, tail) : toRoot
    }
    this.settings.openFiles = this.settings.openFiles.map(rewrite)
    this.settings.recentFiles = this.settings.recentFiles.map((entry) => ({
      ...entry,
      path: rewrite(entry.path)
    }))
    this.settings.recentWorkspaces = [...new Set(this.settings.recentWorkspaces.map(rewrite))].slice(0, 8)
    this.settings.workspaceRoots = [...new Set(this.settings.workspaceRoots.map(rewrite))].slice(0, 12)
    this.settings.activeWorkspaceRoot = rewrite(this.settings.activeWorkspaceRoot)
    await this.persist()
  }

  /** 记录当前打开的文稿，供下次启动恢复 */
  async setOpenFiles(paths: string[]): Promise<void> {
    const next = paths.filter((path) => Boolean(path)).slice(0, 30)
    if (
      next.length === this.settings.openFiles.length &&
      next.every((p, i) => p === this.settings.openFiles[i])
    ) {
      return
    }
    this.settings.openFiles = next
    await this.persist()
  }

  private normalize(settings: AppSettings): AppSettings {
    return {
      schemaVersion: 3,
      appearance: {
        themeMode: ['light', 'dark', 'system'].includes(settings.appearance.themeMode)
          ? settings.appearance.themeMode
          : 'light'
      },
      fileIcon: {
        id: isMdFileIconId(settings.fileIcon?.id) ? settings.fileIcon.id : DEFAULT_MD_FILE_ICON
      },
      typography: {
        fontFamily: ['sans', 'serif', 'mono', 'yahei', 'simsun', 'kaiti', 'simhei', 'fangsong'].includes(
          settings.typography.fontFamily
        )
          ? settings.typography.fontFamily
          : 'sans',
        fontSize: clamp(settings.typography.fontSize, 12, 22, 14),
        lineHeight: clamp(settings.typography.lineHeight, 1.4, 2.6, 2.2),
        maxWidth: clamp(settings.typography.maxWidth, 560, 1100, 740),
        docThemeId: ['default', 'serif', 'minimal'].includes(settings.typography.docThemeId)
          ? settings.typography.docThemeId
          : 'default'
      },
      editor: {
        autosave: Boolean(settings.editor.autosave),
        autosaveDelayMs: clamp(settings.editor.autosaveDelayMs, 300, 10000, 1200),
        typewriter: Boolean(settings.editor.typewriter),
        showLineNumbers: Boolean(settings.editor.showLineNumbers),
        loadRemoteImages: Boolean(settings.editor.loadRemoteImages),
        spellcheck: Boolean(settings.editor.spellcheck)
      },
      agent: {
        approvalMode:
          settings.agent.approvalMode === 'assisted' || settings.agent.approvalMode === 'full_access'
            ? settings.agent.approvalMode
            : 'ask',
        maxRounds: clamp(settings.agent.maxRounds, 2, 24, 12),
        temperature: clamp(settings.agent.temperature, 0, 1.5, 0.3)
      },
      web: {
        enabled: settings.web?.enabled !== false,
        provider: ['tavily', 'bocha', 'searxng', 'yuanbao'].includes(settings.web?.provider ?? '')
          ? settings.web.provider
          : 'tavily',
        endpoint:
          typeof settings.web?.endpoint === 'string' ? settings.web.endpoint.trim().slice(0, 512) : '',
        maxResults: clamp(settings.web?.maxResults ?? 5, 1, 10, 5),
        allowFetch: settings.web?.allowFetch !== false,
        allowBrowser: settings.web?.allowBrowser !== false,
        maxCallsPerTask: clamp(settings.web?.maxCallsPerTask ?? 8, 1, 24, 8)
      },
      prediction: {
        enabled: Boolean(settings.prediction.enabled),
        auto: Boolean(settings.prediction.auto),
        debounceMs: clamp(settings.prediction.debounceMs, 400, 4000, 800),
        maxPerMinute: clamp(settings.prediction.maxPerMinute, 1, 20, 6),
        maxTokens: clamp(settings.prediction.maxTokens, 32, 400, 120)
      },
      export: {
        includeTheme: Boolean(settings.export.includeTheme),
        includeSources: Boolean(settings.export.includeSources),
        pageSize: settings.export.pageSize === 'Letter' ? 'Letter' : 'A4',
        marginMm: clamp(settings.export.marginMm, 5, 40, 18)
      },
      storage: {
        assetsFolder: sanitizeAssetsFolder(settings.storage?.assetsFolder),
        cacheDir:
          typeof settings.storage?.cacheDir === 'string'
            ? settings.storage.cacheDir.trim().slice(0, 512)
            : '',
        demoWorkspaceDir:
          typeof settings.storage?.demoWorkspaceDir === 'string'
            ? settings.storage.demoWorkspaceDir.trim().slice(0, 512)
            : ''
      },
      appBehavior: {
        closeAction: ['ask', 'tray', 'quit'].includes(settings.appBehavior?.closeAction ?? '')
          ? settings.appBehavior.closeAction
          : 'ask',
        restoreSession: settings.appBehavior?.restoreSession !== false,
        autoUpdate: settings.appBehavior?.autoUpdate !== false
      },
      openFiles: Array.isArray(settings.openFiles)
        ? settings.openFiles
            .filter((path): path is string => typeof path === 'string' && Boolean(path.trim()))
            .slice(0, 30)
        : [],
      recentFiles: Array.isArray(settings.recentFiles)
        ? settings.recentFiles
            .filter(
              (entry) => entry && typeof entry === 'object' && typeof entry.path === 'string' && entry.path
            )
            .slice(0, 12)
        : [],
      recentWorkspaces: Array.isArray(settings.recentWorkspaces)
        ? settings.recentWorkspaces
            .filter((item): item is string => typeof item === 'string' && Boolean(item))
            .slice(0, 8)
        : [],
      workspaceRoots: Array.isArray(settings.workspaceRoots)
        ? settings.workspaceRoots
            .filter((item): item is string => typeof item === 'string' && Boolean(item))
            .slice(0, 12)
        : [],
      activeWorkspaceRoot:
        typeof settings.activeWorkspaceRoot === 'string'
          ? settings.activeWorkspaceRoot.trim().slice(0, 512)
          : ''
    }
  }

  private migrate(
    parsed: Omit<Partial<AppSettings>, 'agent'> & {
      agent?: Partial<AppSettings['agent']> & { autoApplyCurrentDocument?: boolean }
    }
  ): AppSettings {
    const merged: AppSettings = {
      ...structuredClone(DEFAULT_SETTINGS),
      ...parsed,
      appearance: { ...DEFAULT_SETTINGS.appearance, ...parsed.appearance },
      fileIcon: { ...DEFAULT_SETTINGS.fileIcon, ...parsed.fileIcon },
      typography: { ...DEFAULT_SETTINGS.typography, ...parsed.typography },
      editor: { ...DEFAULT_SETTINGS.editor, ...parsed.editor },
      agent: {
        ...DEFAULT_SETTINGS.agent,
        ...parsed.agent,
        approvalMode:
          parsed.agent?.approvalMode ??
          (parsed.agent?.autoApplyCurrentDocument === true ? 'assisted' : DEFAULT_SETTINGS.agent.approvalMode)
      },
      web: { ...DEFAULT_SETTINGS.web, ...parsed.web },
      prediction: { ...DEFAULT_SETTINGS.prediction, ...parsed.prediction },
      export: { ...DEFAULT_SETTINGS.export, ...parsed.export },
      storage: { ...DEFAULT_SETTINGS.storage, ...parsed.storage },
      appBehavior: { ...DEFAULT_SETTINGS.appBehavior, ...parsed.appBehavior }
    }
    // v1 的设置结构里没有联网字段，旧配置从未表达过这一意愿；
    // 升级到 v2 时统一按“默认开启”处理，用户之后手动关闭会被正常保留。
    if ((parsed.schemaVersion ?? 1) < 2) merged.web = { ...merged.web, enabled: true }
    // v3 把默认行距从 2.05 放宽到 2.2：仍停留在旧默认值的配置一起放宽，
    // 用户手动调过（或选了紧凑/宽松）的行距保持不动。
    if ((parsed.schemaVersion ?? 1) < 3 && merged.typography.lineHeight === 2.05) {
      merged.typography = { ...merged.typography, lineHeight: 2.2 }
    }
    return this.normalize(merged)
  }

  /** 将当前设置序列化并写入应用设置文件。 */
  persist(): Promise<void> {
    const snapshot = JSON.stringify(this.settings, null, 2)
    this.pendingWrite = this.pendingWrite
      .then(() => atomicWriteFile(appPaths().settingsFile, snapshot))
      .catch((error) => {
        logger.error('settings', '设置保存失败', {
          message: error instanceof Error ? error.message : String(error)
        })
      })
    return this.pendingWrite
  }
}
