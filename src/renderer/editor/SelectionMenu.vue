<script setup lang="ts">
/**
 * 编辑区右键菜单：选中文字后设置行内样式，也提供剪切/复制/粘贴。
 * 页面锁定时只保留复制与全选，读写分离。
 */
import { computed } from 'vue'

type MenuAction =
  | 'bold'
  | 'italic'
  | 'underline'
  | 'strike'
  | 'mark'
  | 'code'
  | 'link'
  | 'clear'
  | 'cut'
  | 'copy'
  | 'paste'
  | 'selectAll'
  | 'copyImage'
  | 'cutImage'

interface MenuItem {
  id: MenuAction | 'sep'
  label?: string
  shortcut?: string
  needSelection?: boolean
}

const props = defineProps<{
  x: number
  y: number
  hasSelection: boolean
  locked?: boolean
  /** 右键点在图片 Widget 上：只给图片自己的复制/剪切，不显示文字排版项 */
  image?: boolean
}>()
defineEmits<{ action: [id: MenuAction]; close: [] }>()

const textGroups: MenuItem[][] = [
  [
    { id: 'bold', label: '加粗', shortcut: 'Ctrl B', needSelection: true },
    { id: 'italic', label: '斜体', shortcut: 'Ctrl I', needSelection: true },
    { id: 'underline', label: '下划线', shortcut: 'Ctrl U', needSelection: true },
    { id: 'mark', label: '高亮', needSelection: true },
    { id: 'strike', label: '删除线', needSelection: true },
    { id: 'code', label: '行内代码', needSelection: true }
  ],
  [
    { id: 'link', label: '插入链接', needSelection: true },
    { id: 'clear', label: '清除格式', needSelection: true }
  ],
  [
    { id: 'cut', label: '剪切', shortcut: 'Ctrl X', needSelection: true },
    { id: 'copy', label: '复制', shortcut: 'Ctrl C', needSelection: true },
    { id: 'paste', label: '粘贴' },
    { id: 'selectAll', label: '全选', shortcut: 'Ctrl A' }
  ]
]

const visibleGroups = computed<MenuItem[][]>(() => {
  if (props.image) {
    return [
      [
        { id: 'copyImage', label: '复制图片' },
        // 锁定态只读：图片可以复制，但不能从正文里剪走
        ...(props.locked ? [] : [{ id: 'cutImage' as const, label: '剪切图片' }])
      ]
    ]
  }
  return textGroups
    .map((group) =>
      props.locked ? group.filter((item) => item.id === 'copy' || item.id === 'selectAll') : group
    )
    .filter((group) => group.length > 0)
})

function disabled(item: MenuItem): boolean {
  return Boolean(item.needSelection) && !props.hasSelection
}
</script>

<template>
  <div
    class="selection-menu"
    role="menu"
    :style="{ left: `${x}px`, top: `${y}px` }"
    @pointerdown.stop
    @mousedown.prevent
    @click.stop
    @contextmenu.prevent
  >
    <template v-for="(group, index) in visibleGroups" :key="index">
      <span v-if="index > 0" class="menu-sep" />
      <button
        v-for="item in group"
        :key="item.id"
        role="menuitem"
        :disabled="disabled(item)"
        @click="$emit('action', item.id as MenuAction)"
      >
        <span>{{ item.label }}</span>
        <small v-if="item.shortcut">{{ item.shortcut }}</small>
      </button>
    </template>
    <span v-if="locked && !image" class="locked-hint">页面已锁定，解锁后可编辑</span>
  </div>
</template>

<style scoped>
.selection-menu {
  position: absolute;
  z-index: 70;
  min-width: 186px;
  padding: 5px;
  border: 1px solid var(--line);
  border-radius: 8px;
  background: var(--card);
  box-shadow: 0 14px 40px rgba(0, 0, 0, 0.16);
  display: flex;
  flex-direction: column;
  /* 选区靠近窗口顶部时会浮在 .editor-toolbar 的拖拽区上，需显式排除 */
  -webkit-app-region: no-drag;
}

.selection-menu button {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 18px;
  padding: 6px 9px;
  border-radius: 5px;
  font-size: 11px;
  color: var(--text);
  text-align: left;
  background: transparent;
}

.selection-menu button:hover:not(:disabled) {
  background: var(--hover);
}

.selection-menu button:disabled {
  color: var(--muted);
  opacity: 0.5;
  cursor: default;
}

.selection-menu small {
  font-size: 9px;
  color: var(--muted);
}

.menu-sep {
  height: 1px;
  margin: 4px 6px;
  background: var(--line);
}

.locked-hint {
  margin: 4px 6px 2px;
  padding-top: 6px;
  border-top: 1px solid var(--line);
  font-size: 9px;
  color: var(--muted);
}
</style>
