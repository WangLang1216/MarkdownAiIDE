/**
 * 文稿主题服务：只提供随应用内置的三款排版主题。
 * 主题只影响正文预览与导出，不污染应用工具栏。
 */

import type { DocThemeInfo } from '@shared/types'
import { AppError } from '@shared/errors'
import type { SettingsStore } from '../settings/store'

/** 列出随应用提供的文稿排版主题。 */
export const BUILTIN_THEMES: DocThemeInfo[] = [
  {
    themeId: 'default',
    name: '小彭友 · 默认',
    builtinFont: 'sans'
  },
  {
    themeId: 'serif',
    name: '纸感 · 衬线',
    builtinFont: 'serif'
  },
  {
    themeId: 'minimal',
    name: '极简 · 留白',
    builtinFont: 'sans'
  }
]

/** 负责列出内置文稿主题并更新当前选择。 */
export class ThemeService {
  /** 绑定设置服务，以保存读取当前主题选择。 */
  constructor(private readonly settings: SettingsStore) {}

  /** 返回内置主题列表。 */
  list(): DocThemeInfo[] {
    return BUILTIN_THEMES
  }

  /** 将指定文稿主题设置为当前主题。 */
  async activate(themeId: string): Promise<DocThemeInfo[]> {
    if (!BUILTIN_THEMES.some((theme) => theme.themeId === themeId)) {
      throw new AppError('THEME_INVALID', '主题不存在。')
    }
    await this.settings.update({ typography: { docThemeId: themeId } })
    return this.list()
  }
}
