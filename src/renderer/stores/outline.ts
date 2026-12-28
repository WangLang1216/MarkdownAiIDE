/**
 * 当前文稿目录：统一解析标题树与阅读统计，供左侧目录面板与布局自动显隐共用。
 * 切换文稿时立即重算并按是否有标题决定目录抽屉默认展开或收起；
 * 同一文稿内编辑时节流重算，避免打字过程中频繁解析。
 */

import { ref, watch } from 'vue'
import { defineStore } from 'pinia'
import { countText, parseOutline } from '@shared/markdown/outline'
import type { OutlineNode } from '@shared/types'
import { useDocumentsStore } from './documents'
import { useUiStore } from './ui'

export const useOutlineStore = defineStore('outline', () => {
  const documents = useDocumentsStore()
  const ui = useUiStore()
  const outline = ref<OutlineNode[]>([])
  const stats = ref({ words: 0, readingMinutes: 1 })
  let timer = 0

  function recompute(): void {
    const text = documents.activeText
    outline.value = parseOutline(text)
    const counted = countText(text)
    stats.value = { words: counted.words, readingMinutes: counted.readingMinutes }
  }

  watch(
    () => documents.activeId,
    () => {
      window.clearTimeout(timer)
      recompute()
      // 打开有标题的文稿时默认展开目录；没有标题的目录信息时不展开
      ui.setOutlineVisible(outline.value.length > 0)
    },
    { immediate: true }
  )

  watch(
    () => documents.activeText,
    () => {
      window.clearTimeout(timer)
      timer = window.setTimeout(recompute, 200)
    }
  )

  return { outline, stats }
})
