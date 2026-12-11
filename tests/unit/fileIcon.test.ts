import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import { DEFAULT_MD_FILE_ICON, MD_FILE_ICONS, isMdFileIconId } from '../../src/shared/fileIcon'

/** 文稿图标清单与设置、资源文件必须一一对应，缺一个就会在界面上露出空图标。 */
describe('文稿图标清单', () => {
  it('id 不重复，名字与说明都不为空', () => {
    const ids = MD_FILE_ICONS.map((option) => option.id)
    expect(new Set(ids).size).toBe(ids.length)
    for (const option of MD_FILE_ICONS) {
      expect(option.name.trim()).not.toBe('')
      expect(option.hint.trim()).not.toBe('')
    }
  })

  it('默认图标在清单里', () => {
    expect(isMdFileIconId(DEFAULT_MD_FILE_ICON)).toBe(true)
  })

  it('拒绝未知或非法 id，避免设置里写入脏值', () => {
    expect(isMdFileIconId('brand')).toBe(false)
    expect(isMdFileIconId('')).toBe(false)
    expect(isMdFileIconId(null)).toBe(false)
    expect(isMdFileIconId(42)).toBe(false)
  })

  it('每款图标都有生成好的 .ico 资源', () => {
    for (const option of MD_FILE_ICONS) {
      const path = join(__dirname, '../../resources/md-icons', `${option.id}.ico`)
      expect(existsSync(path), `缺少 ${option.id}.ico，请先跑 scripts/generate-md-icons.cjs`).toBe(true)
    }
  })
})
