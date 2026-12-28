<script setup lang="ts">
/**
 * 左侧目录：标题树、当前章节高亮、定位与阅读进度。
 */
import { computed } from 'vue'
import type { OutlineNode } from '@shared/types'
import { useUiStore } from '../stores/ui'
import { useOutlineStore } from '../stores/outline'
import Icon from '../components/Icon.vue'

const ui = useUiStore()
const outlineStore = useOutlineStore()

const outline = computed(() => outlineStore.outline)
const stats = computed(() => outlineStore.stats)

const activeId = computed(() => {
  const offset = ui.cursorOffset
  let active: OutlineNode | null = null
  for (const node of outline.value) {
    if (node.from <= offset) active = node
    else break
  }
  return active?.sectionId ?? null
})

const progress = computed(() => Math.round(ui.scrollRatio * 100))

function jump(node: OutlineNode): void {
  ui.cursorOffset = node.from
  ui.outlineJump = { from: node.from }
}
</script>

<template>
  <aside class="outline-panel">
    <div class="outline-heading">
      <Icon name="list" :size="15" />
      <b>文档目录</b>
    </div>

    <nav class="outline-nav" :class="{ 'no-rail': outline.length < 2 }" aria-label="文档目录">
      <button
        v-for="node in outline"
        :key="node.sectionId"
        :class="[
          `lvl-${Math.min(node.level, 4)}`,
          {
            active: node.sectionId === activeId && node.level <= 2,
            sub: node.level > 2,
            'sub-active': node.sectionId === activeId && node.level > 2
          }
        ]"
        :title="node.headingPath.join(' › ')"
        @click="jump(node)"
      >
        {{ node.title }}
      </button>
      <p v-if="!outline.length" class="outline-empty">当前文档还没有标题</p>
    </nav>

    <div class="outline-bottom">
      <span>阅读进度</span>
      <b>{{ progress }}%</b>
      <div class="progress-track"><i :style="{ width: `${progress}%` }" /></div>
      <small
        ><Icon name="clock" :size="11" />约 {{ stats.readingMinutes }} 分钟阅读 · {{ stats.words }} 字</small
      >
    </div>
  </aside>
</template>

<style scoped>
.outline-empty {
  font-size: 10px;
  color: var(--muted);
  padding: 6px 4px;
}
</style>
