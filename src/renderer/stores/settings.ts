/**
 * 设置与外观：应用主题与文稿排版。
 * 应用外观与文稿主题严格分离。
 */

import { computed, ref, watch } from 'vue'
import { defineStore } from 'pinia'
import type { AppInfo, AppSettings, DocThemeInfo, PartialSettings, ThemeMode } from '@shared/types'
import { DEFAULT_MD_FILE_ICON } from '@shared/fileIcon'
import { docThemePreset, resolveArticleTypography } from '@shared/docTheme'

const DEFAULT_SETTINGS: AppSettings = {
  schemaVersion: 3,
  appearance: { themeMode: 'light' },
  fileIcon: { id: DEFAULT_MD_FILE_ICON },
  typography: { fontFamily: 'sans', fontSize: 14, lineHeight: 2.2, maxWidth: 740, docThemeId: 'default' },
  editor: {
    autosave: true,
    autosaveDelayMs: 1200,
    typewriter: false,
    showLineNumbers: true,
    loadRemoteImages: false,
    spellcheck: false
  },
  agent: { approvalMode: 'ask', maxRounds: 12, temperature: 0.3 },
  web: {
    enabled: true,
    provider: 'tavily',
    endpoint: '',
    maxResults: 5,
    allowFetch: true,
    allowBrowser: true,
    maxCallsPerTask: 8
  },
  prediction: { enabled: true, auto: true, debounceMs: 800, maxPerMinute: 6, maxTokens: 120 },
  export: { includeTheme: true, includeSources: true, pageSize: 'A4', marginMm: 18 },
  storage: { assetsFolder: 'assets', cacheDir: '', demoWorkspaceDir: '' },
  appBehavior: { closeAction: 'ask', restoreSession: true, autoUpdate: true },
  openFiles: [],
  recentFiles: [],
  recentWorkspaces: [],
  workspaceRoots: [],
  activeWorkspaceRoot: ''
}

/** 维护渲染端应用设置和 Provider 列表，并同步主进程更新。 */
export const useSettingsStore = defineStore('settings', () => {
  const settings = ref<AppSettings>(structuredClone(DEFAULT_SETTINGS))
  const appInfo = ref<AppInfo | null>(null)
  const themes = ref<DocThemeInfo[]>([])
  const loaded = ref(false)
  const systemDark = ref(false)

  const resolvedTheme = computed<'light' | 'dark'>(() => {
    const mode: ThemeMode = settings.value.appearance.themeMode
    if (mode === 'system') return systemDark.value ? 'dark' : 'light'
    return mode
  })

  const isDark = computed(() => resolvedTheme.value === 'dark')

  let media: MediaQueryList | null = null

  async function load(): Promise<void> {
    const [nextSettings, info, themeList] = await Promise.all([
      window.api.settings.get(),
      window.api.app.info(),
      window.api.themes.list()
    ])
    settings.value = nextSettings
    appInfo.value = info
    themes.value = themeList
    loaded.value = true
    apply()
  }

  async function update(patch: PartialSettings): Promise<void> {
    settings.value = await window.api.settings.update(withoutThemeFontOverride(patch))
    apply()
    appInfo.value = appInfo.value ? { ...appInfo.value } : null
  }

  async function reset(): Promise<void> {
    settings.value = await window.api.settings.reset()
    apply()
  }

  /**
   * 主题可能指定了正文字体；此时手动更换字体视为退出该主题，
   * 避免「字体选择器改了但正文没变」。
   */
  function withoutThemeFontOverride(patch: PartialSettings): PartialSettings {
    const nextFont = patch.typography?.fontFamily
    if (!nextFont || nextFont === settings.value.typography.fontFamily) return patch
    if (!docThemePreset(settings.value.typography.docThemeId).fontFamily) return patch
    return { ...patch, typography: { ...patch.typography, docThemeId: 'default' } }
  }

  function apply(): void {
    const root = document.documentElement
    const article = resolveArticleTypography(settings.value.typography)
    root.dataset.theme = resolvedTheme.value
    root.dataset.docFont = settings.value.typography.fontFamily
    root.dataset.docStyle = article.docStyle
    root.style.setProperty('--article-size', `${article.fontSize}px`)
    root.style.setProperty('--article-line', String(article.lineHeight))
    root.style.setProperty('--article-width', `${article.width}px`)
    root.style.setProperty('--article-font', article.font)
  }

  function initSystemTheme(): void {
    if (media) return
    media = window.matchMedia('(prefers-color-scheme: dark)')
    systemDark.value = media.matches
    media.addEventListener('change', (event) => {
      systemDark.value = event.matches
      if (settings.value.appearance.themeMode === 'system') apply()
    })
    apply()
  }

  async function activateTheme(themeId: string): Promise<void> {
    themes.value = await window.api.themes.activate(themeId)
    settings.value = await window.api.settings.get()
    apply()
  }

  async function refreshAppInfo(): Promise<void> {
    appInfo.value = await window.api.app.info()
  }

  watch(resolvedTheme, () => apply())

  return {
    settings,
    appInfo,
    themes,
    loaded,
    resolvedTheme,
    isDark,
    load,
    update,
    reset,
    apply,
    initSystemTheme,
    activateTheme,
    refreshAppInfo
  }
})
