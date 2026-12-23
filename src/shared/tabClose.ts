/**
 * 标签栏右键批量关闭：按右键点击的标签位置计算需要关闭的标签范围。
 */

import type { DocumentSnapshot } from './types'

/** 标签右键菜单提供的批量关闭范围。 */
export type TabCloseScope = 'left' | 'right' | 'others' | 'all'

type TabLike = { snapshot: Pick<DocumentSnapshot, 'documentId'> }

/**
 * 按右键点击的标签选出要关闭的标签，保持标签栏从左到右的顺序。
 * 右键的标签已不在列表中时返回空数组，避免误关其他标签。
 */
export function selectTabsToClose<T extends TabLike>(
  tabs: readonly T[],
  anchorId: string,
  scope: TabCloseScope
): T[] {
  const index = tabs.findIndex((tab) => tab.snapshot.documentId === anchorId)
  if (index < 0) return []
  if (scope === 'left') return tabs.slice(0, index)
  if (scope === 'right') return tabs.slice(index + 1)
  if (scope === 'others') return tabs.filter((tab) => tab.snapshot.documentId !== anchorId)
  return [...tabs]
}
