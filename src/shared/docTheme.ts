/**
 * 内置文稿主题：正文家族、版心与主题标识集中在这里解析。
 * 编辑器、预览和导出共用同一份结果，避免三处各写一套。
 */

import type { AppSettings, DocFontFamily } from './types'

/** 三个随应用提供、会真正改变正文样式的文稿主题。 */
export type BuiltinDocStyle = 'default' | 'serif' | 'minimal'

/** 与设置面板字体选项一一对应的字体族。 */
export const DOC_FONT_STACKS: Record<DocFontFamily, string> = {
  sans: '"Segoe UI", "Microsoft YaHei", system-ui, sans-serif',
  serif: 'Georgia, "Times New Roman", "SimSun", serif',
  mono: 'var(--mono-font)',
  yahei: '"Microsoft YaHei", "PingFang SC", sans-serif',
  simsun: '"SimSun", "Songti SC", serif',
  kaiti: '"KaiTi", "Kaiti SC", serif',
  simhei: '"SimHei", "Heiti SC", sans-serif',
  fangsong: '"FangSong", "STFangsong", serif'
}

/** 描述一个内置主题对排版设置的覆盖范围。 */
export interface DocThemePreset {
  style: BuiltinDocStyle
  /** 主题指定的正文字体；null 表示沿用「排版」中的字体选择。 */
  fontFamily: DocFontFamily | null
  /** 主题允许的版心宽度上限；null 表示沿用「排版」中的正文宽度。 */
  maxWidth: number | null
}

const PRESETS: Record<BuiltinDocStyle, DocThemePreset> = {
  default: { style: 'default', fontFamily: null, maxWidth: null },
  serif: { style: 'serif', fontFamily: 'serif', maxWidth: null },
  minimal: { style: 'minimal', fontFamily: null, maxWidth: 640 }
}

/** 把任意主题标识收敛到三个内置样式；导入主题按默认样式处理。 */
export function docThemeStyle(themeId: string): BuiltinDocStyle {
  return themeId === 'serif' || themeId === 'minimal' ? themeId : 'default'
}

/** 读取主题的覆盖规则。 */
export function docThemePreset(themeId: string): DocThemePreset {
  return PRESETS[docThemeStyle(themeId)]
}

/** 应用或导出时真正生效的正文排版值。 */
export interface ResolvedArticleTypography {
  /** 写到根节点 data-doc-style 上，供主题装饰规则匹配。 */
  docStyle: BuiltinDocStyle
  font: string
  fontSize: number
  lineHeight: number
  width: number
}

/** 合并「排版」设置与文稿主题，得到唯一的生效值。 */
export function resolveArticleTypography(typography: AppSettings['typography']): ResolvedArticleTypography {
  const preset = docThemePreset(typography.docThemeId)
  const fontFamily = preset.fontFamily ?? typography.fontFamily
  return {
    docStyle: preset.style,
    font: DOC_FONT_STACKS[fontFamily],
    fontSize: typography.fontSize,
    lineHeight: typography.lineHeight,
    width: preset.maxWidth ? Math.min(typography.maxWidth, preset.maxWidth) : typography.maxWidth
  }
}
