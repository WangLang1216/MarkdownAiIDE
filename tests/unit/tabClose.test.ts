import { describe, expect, it } from 'vitest'
import { selectTabsToClose } from '@shared/tabClose'

const tabs = ['a', 'b', 'c', 'd'].map((documentId) => ({ snapshot: { documentId } }))
const ids = (list: Array<{ snapshot: { documentId: string } }>): string[] =>
  list.map((tab) => tab.snapshot.documentId)

describe('标签右键批量关闭范围', () => {
  it('关闭左侧标签只取右键标签左侧的标签', () => {
    expect(ids(selectTabsToClose(tabs, 'c', 'left'))).toEqual(['a', 'b'])
    expect(selectTabsToClose(tabs, 'a', 'left')).toEqual([])
  })

  it('关闭右侧标签只取右键标签右侧的标签', () => {
    expect(ids(selectTabsToClose(tabs, 'b', 'right'))).toEqual(['c', 'd'])
    expect(selectTabsToClose(tabs, 'd', 'right')).toEqual([])
  })

  it('关闭其他标签保留右键的标签与原顺序', () => {
    expect(ids(selectTabsToClose(tabs, 'b', 'others'))).toEqual(['a', 'c', 'd'])
  })

  it('关闭全部标签返回所有标签', () => {
    expect(ids(selectTabsToClose(tabs, 'c', 'all'))).toEqual(['a', 'b', 'c', 'd'])
  })

  it('右键标签不存在时不关闭任何标签', () => {
    expect(selectTabsToClose(tabs, 'missing', 'all')).toEqual([])
    expect(selectTabsToClose(tabs, 'missing', 'left')).toEqual([])
  })
})
