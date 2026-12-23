import { describe, expect, it } from 'vitest'
import { DOC_FONT_STACKS, docThemePreset, docThemeStyle, resolveArticleTypography } from '@shared/docTheme'

const base = {
  fontFamily: 'sans' as const,
  fontSize: 14,
  lineHeight: 2.05,
  maxWidth: 740,
  docThemeId: 'default'
}

describe('resolveArticleTypography', () => {
  it('默认主题完全沿用排版设置', () => {
    const article = resolveArticleTypography(base)
    expect(article.docStyle).toBe('default')
    expect(article.font).toBe(DOC_FONT_STACKS.sans)
    expect(article.width).toBe(740)
    expect(article.fontSize).toBe(14)
    expect(article.lineHeight).toBe(2.05)
  })

  it('衬线主题指定正文字体，但不改变用户选择的宽度', () => {
    const article = resolveArticleTypography({ ...base, docThemeId: 'serif', maxWidth: 820 })
    expect(article.docStyle).toBe('serif')
    expect(article.font).toBe(DOC_FONT_STACKS.serif)
    expect(article.width).toBe(820)
  })

  it('极简主题把版心限制在 640px，用户收窄时仍以用户为准', () => {
    expect(resolveArticleTypography({ ...base, docThemeId: 'minimal', maxWidth: 900 }).width).toBe(640)
    expect(resolveArticleTypography({ ...base, docThemeId: 'minimal', maxWidth: 560 }).width).toBe(560)
  })

  it('未知或已移除主题回落到默认样式，仍使用用户的字体选择', () => {
    expect(docThemeStyle('theme_abc')).toBe('default')
    expect(docThemePreset('theme_abc').fontFamily).toBeNull()
    const article = resolveArticleTypography({ ...base, docThemeId: 'theme_abc', fontFamily: 'kaiti' })
    expect(article.docStyle).toBe('default')
    expect(article.font).toBe(DOC_FONT_STACKS.kaiti)
  })
})
