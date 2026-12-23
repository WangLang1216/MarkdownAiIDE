<script setup lang="ts">
/**
 * 中间工作区：标签页、编辑模式、格式操作、文档区、AI 面板与状态栏。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useDocumentsStore } from '../stores/documents'
import { useUiStore } from '../stores/ui'
import {
  closeTabWithConfirm,
  closeTabsByScope,
  insertImageElement,
  togglePageLock
} from '../lib/actions'
import type { TabCloseScope } from '@shared/tabClose'
import { editorApi } from '../lib/editorApi'
import { ELEMENT_SNIPPETS, EXTENDED_SNIPPETS, type SnippetDefinition } from '../editor/snippets'
import { snippetToolbarBadge } from '../editor/elementBadges'
import DocumentArea from '../editor/DocumentArea.vue'
import AiDock from '../ai/AiDock.vue'
import StatusBar from './StatusBar.vue'
import Icon from '../components/Icon.vue'
import type { ContentWidth, EditorMode } from '../types'

const documents = useDocumentsStore()
const ui = useUiStore()

interface ToolbarItem {
  id: string
  label: string
  glyph?: string
  icon?: string
}

/** 顶栏元素条：基础元素与扩展语法元素全部平铺，顺序与左侧面板一致。 */
function toToolbarItems(list: SnippetDefinition[]): ToolbarItem[] {
  return list.map((snippet) => ({
    id: snippet.id,
    label: snippet.label,
    ...snippetToolbarBadge(snippet)
  }))
}

const basicElements = toToolbarItems(ELEMENT_SNIPPETS)
const extendedElements = toToolbarItems(EXTENDED_SNIPPETS)

const modes: Array<{ value: EditorMode; label: string; icon: string }> = [
  { value: 'live', label: '即时渲染', icon: 'pen' },
  { value: 'source', label: '源码', icon: 'code' },
  { value: 'split', label: '分屏', icon: 'columns' }
]

const widths: Array<{ value: ContentWidth; label: string; title: string }> = [
  { value: 'default', label: '默认', title: '默认居中宽度' },
  { value: 'full', label: '铺满', title: '铺满可用宽度' },
  { value: 'narrow', label: '较窄', title: '较窄居中宽度' }
]

/** 锁定/解锁页面，并说明锁定后的行为，避免误以为编辑器失灵 */
function toggleLock(): void {
  togglePageLock()
}

/* --------------------------- 拖入标签栏 --------------------------- */

const tabsRef = ref<HTMLElement | null>(null)
const formatRef = ref<HTMLElement | null>(null)
const tabDropActive = ref(false)
const draggedTab = ref<string | null>(null)
const tabInsertion = ref<{ id: string; after: boolean } | null>(null)
const TAB_DRAG_TYPE = 'application/x-moye-document-tab'
const tabsOverflow = ref(false)
const canScrollLeft = ref(false)
const canScrollRight = ref(false)
let tabsObserver: ResizeObserver | null = null
const DROP_EXTENSIONS = /\.(md|markdown|mdx|txt)$/i
let tabDragDepth = 0

function beginTabDrag(event: DragEvent, documentId: string): void {
  if (!event.dataTransfer || documents.tabs.length < 2) {
    event.preventDefault()
    return
  }
  event.dataTransfer.effectAllowed = 'move'
  event.dataTransfer.setData(TAB_DRAG_TYPE, documentId)
  draggedTab.value = documentId
}

function endTabDrag(): void {
  draggedTab.value = null
  tabInsertion.value = null
}

function isTabDrag(event: DragEvent): boolean {
  return Boolean(draggedTab.value && event.dataTransfer?.types.includes(TAB_DRAG_TYPE))
}

function findTabInsertion(x: number): { id: string; after: boolean } | null {
  const tabs = tabsRef.value?.querySelectorAll<HTMLElement>('[data-tab-id]')
  if (!tabs?.length) return null
  for (const tab of tabs) {
    const bounds = tab.getBoundingClientRect()
    if (x < bounds.left + bounds.width / 2) return { id: tab.dataset.tabId!, after: false }
  }
  return { id: tabs[tabs.length - 1].dataset.tabId!, after: true }
}

function hasFiles(event: DragEvent): boolean {
  return Boolean(event.dataTransfer?.types.includes('Files'))
}

function onTabDragEnter(event: DragEvent): void {
  if (!hasFiles(event)) return
  tabDragDepth += 1
  tabDropActive.value = true
}

function onTabDragOver(event: DragEvent): void {
  if (isTabDrag(event) && event.dataTransfer) {
    event.preventDefault()
    event.dataTransfer.dropEffect = 'move'
    const strip = tabsRef.value
    if (strip && strip.scrollWidth > strip.clientWidth) {
      const bounds = strip.getBoundingClientRect()
      if (event.clientX < bounds.left + 22) strip.scrollLeft -= 18
      else if (event.clientX > bounds.right - 22) strip.scrollLeft += 18
    }
    tabInsertion.value = findTabInsertion(event.clientX)
    return
  }
  if (!hasFiles(event)) return
  event.preventDefault()
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy'
}

function onTabDragLeave(event: DragEvent): void {
  if (isTabDrag(event)) {
    if (!(event.currentTarget as HTMLElement).contains(event.relatedTarget as Node | null))
      tabInsertion.value = null
    return
  }
  if (!hasFiles(event)) return
  tabDragDepth = Math.max(0, tabDragDepth - 1)
  if (!tabDragDepth) tabDropActive.value = false
}

/** 打开拖入的文稿路径列表；拖入属于显式授权，允许工作区外文件，并置为只读 */
async function openDroppedPaths(rawPaths: string[]): Promise<void> {
  const accepted = rawPaths.filter((path) => DROP_EXTENSIONS.test(path))
  if (!accepted.length) {
    ui.toast('只能拖入 Markdown 或文本文件', 'warning')
    return
  }
  let opened = 0
  for (const path of accepted) {
    const name = path.split(/[\\/]/).pop() ?? path
    if (!path) {
      ui.toast(`无法获取 ${name} 的路径`, 'error')
      continue
    }
    try {
      const snapshot = await window.api.documents.openDropped(path)
      documents.upsertFromOutside(snapshot, true)
      opened += 1
    } catch (error) {
      ui.toast((error as Error).message || `打开 ${name} 失败`, 'error')
    }
  }
  if (!opened) return
  ui.toast(opened > 1 ? `已打开 ${opened} 个文件，当前文稿已设为只读` : '已打开文件并设为只读', 'success', 2000)
}

/** 拖入标签栏：逐个打开文稿，并以只读状态打开，避免拖入即误改 */
async function onTabDrop(event: DragEvent): Promise<void> {
  if (isTabDrag(event)) {
    const source = event.dataTransfer?.getData(TAB_DRAG_TYPE)
    const target = findTabInsertion(event.clientX)
    const isLocalSource = source && source === draggedTab.value
    endTabDrag()
    if (isLocalSource && target) await documents.moveTab(source, target.id, target.after)
    return
  }
  tabDragDepth = 0
  tabDropActive.value = false
  const files = Array.from(event.dataTransfer?.files ?? [])
  if (!files.length) return
  event.preventDefault()
  const paths = files
    .filter((file) => DROP_EXTENSIONS.test(file.name))
    .map((file) => window.api.app.pathForFile(file))
    .filter((path): path is string => Boolean(path))
  if (!files.some((file) => DROP_EXTENSIONS.test(file.name))) {
    ui.toast('只能拖入 Markdown 或文本文件', 'warning')
    return
  }
  if (!paths.length) {
    // Tauri WebView 不提供 HTML5 File 的本地路径，由下方系统拖放事件桥接手
    return
  }
  await openDroppedPaths(paths)
}

const TAURI_DROP_EVENT = 'moye:tauri-drop'

/* --------------------------- 标签右键菜单 --------------------------- */

interface TabMenuState {
  documentId: string
  x: number
  y: number
}

const tabMenu = ref<TabMenuState | null>(null)
/** 估算的菜单尺寸：用于把弹出位置收在视口内，贴近右下角时不被裁掉 */
const TAB_MENU_WIDTH = 188
const TAB_MENU_HEIGHT = 172

/** 菜单展示数据：随标签列表变化实时计算各关闭项是否可用 */
const tabMenuView = computed(() => {
  const menu = tabMenu.value
  if (!menu) return null
  const index = documents.tabs.findIndex((tab) => tab.snapshot.documentId === menu.documentId)
  if (index < 0) return null
  return {
    ...menu,
    hasLeft: index > 0,
    hasRight: index < documents.tabs.length - 1,
    hasOthers: documents.tabs.length > 1
  }
})

function openTabMenu(event: MouseEvent, documentId: string): void {
  // 键盘触发右键菜单（菜单键 / Shift+F10）时没有指针坐标，退回到标签自身的位置
  const rect = (event.currentTarget as HTMLElement | null)?.getBoundingClientRect()
  const keyboard = event.clientX === 0 && event.clientY === 0
  const anchorX = keyboard && rect ? rect.left : event.clientX
  const anchorY = keyboard && rect ? rect.bottom : event.clientY
  tabMenu.value = {
    documentId,
    x: Math.max(8, Math.min(anchorX, window.innerWidth - TAB_MENU_WIDTH - 8)),
    y: Math.max(8, Math.min(anchorY, window.innerHeight - TAB_MENU_HEIGHT - 8))
  }
}

function closeTabMenu(): void {
  if (tabMenu.value) tabMenu.value = null
}

function onTabMenuKeydown(event: KeyboardEvent): void {
  if (event.key === 'Escape') closeTabMenu()
}

/** 在标签以外的地方再次右键时收起菜单（标签自身已阻止冒泡，不会误关新菜单） */
function onDocumentContextMenu(): void {
  closeTabMenu()
}

function runTabMenu(scope: TabCloseScope): void {
  const menu = tabMenu.value
  tabMenu.value = null
  if (menu) void closeTabsByScope(scope, menu.documentId)
}

/** Tauri 系统拖放桥：按落点是否在标签栏内决定是否作为标签打开 */
function onTauriDropEvent(event: Event): void {
  const detail = (event as CustomEvent<{ type: string; paths: string[]; position: { x: number; y: number } }>)
    .detail
  if (!detail) return
  const shell = tabsRef.value?.closest<HTMLElement>('.tabs-shell')
  const rect = shell?.getBoundingClientRect()
  const ratio = window.devicePixelRatio || 1
  const x = detail.position.x / ratio
  const y = detail.position.y / ratio
  const inside = Boolean(rect && x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom)
  if (detail.type === 'leave') {
    tabDragDepth = 0
    tabDropActive.value = false
    return
  }
  if (!inside) {
    if (detail.type === 'drop') tabDropActive.value = false
    return
  }
  if (detail.type === 'enter' || detail.type === 'over') {
    tabDropActive.value = true
    return
  }
  if (detail.type === 'drop') {
    tabDragDepth = 0
    tabDropActive.value = false
    void openDroppedPaths(detail.paths)
  }
}

/** 刷新标签区的溢出与左右可滚动状态，供箭头显隐与禁用 */
function updateTabScrollState(): void {
  const el = tabsRef.value
  if (!el) return
  const max = el.scrollWidth - el.clientWidth
  tabsOverflow.value = max > 1
  canScrollLeft.value = max > 1 && el.scrollLeft > 2
  canScrollRight.value = max > 1 && el.scrollLeft < max - 2
}

function onTabsScroll(): void {
  closeTabMenu()
  updateTabScrollState()
}

/** 左右按钮：按可视宽度滚动约七成，留出上下文 */
function scrollTabs(direction: -1 | 1): void {
  const el = tabsRef.value
  if (!el) return
  el.scrollBy({
    left: direction * Math.max(120, Math.round(el.clientWidth * 0.7)),
    behavior: 'smooth'
  })
}

/** 滚轮在标签栏上转成横向滚动；没有溢出时不拦截，避免影响外部滚动 */
function onTabsWheel(event: WheelEvent): void {
  const el = tabsRef.value
  if (!el || el.scrollWidth <= el.clientWidth + 1) return
  const delta = event.deltaY || event.deltaX
  if (!delta) return
  event.preventDefault()
  el.scrollLeft += delta
}

/**
 * 元素条只在窗口极窄、按钮密度压到底仍放不下时才横向滚动。
 * 与标签栏一致：把纵向滚轮转成横向，没有溢出就直接放行给外部。
 */
function onFormatWheel(event: WheelEvent): void {
  const el = formatRef.value
  if (!el || el.scrollWidth <= el.clientWidth + 1) return
  const delta = Math.abs(event.deltaY) >= Math.abs(event.deltaX) ? event.deltaY : event.deltaX
  if (!delta) return
  event.preventDefault()
  el.scrollLeft += delta
}

/** 让活动标签完整露出（左右各留 8px），而不是只保证露出一点 */
function revealActiveTab(smooth = true): void {
  const el = tabsRef.value
  const tab = el?.querySelector<HTMLElement>('.doc-tab.active')
  if (!el || !tab) return
  const tabRect = tab.getBoundingClientRect()
  const rect = el.getBoundingClientRect()
  const pad = 8
  let delta = 0
  if (tabRect.left < rect.left + pad) delta = tabRect.left - rect.left - pad
  else if (tabRect.right > rect.right - pad) delta = tabRect.right - rect.right + pad
  if (!delta) return
  el.scrollBy({ left: delta, behavior: smooth ? 'smooth' : 'auto' })
}

// 新标签或切换标签后把活动标签滚入可视区，避免标签很多时“打开了却看不到”
watch(
  () => documents.activeId,
  async () => {
    await nextTick()
    revealActiveTab()
    updateTabScrollState()
  }
)

// 标签数量变化（打开/关闭）后同步箭头状态，并保证活动标签可见
watch(
  () => documents.tabs.length,
  async (count) => {
    await nextTick()
    updateTabScrollState()
    revealActiveTab()
    // 关闭最后一个标签时收起 AI 编辑区与目录，让默认背景保持干净
    if (count === 0) {
      ui.setAiCollapsed(true)
      ui.setOutlineVisible(false)
    }
  }
)

onMounted(async () => {
  await nextTick()
  if (!documents.tabs.length) {
    ui.setAiCollapsed(true)
    ui.setOutlineVisible(false)
  }
  updateTabScrollState()
  revealActiveTab(false)
  window.addEventListener(TAURI_DROP_EVENT, onTauriDropEvent)
  document.addEventListener('click', closeTabMenu)
  document.addEventListener('contextmenu', onDocumentContextMenu)
  document.addEventListener('keydown', onTabMenuKeydown)
  window.addEventListener('blur', closeTabMenu)
  window.addEventListener('resize', closeTabMenu)
  const el = tabsRef.value
  if (el && typeof ResizeObserver === 'function') {
    tabsObserver = new ResizeObserver(() => {
      updateTabScrollState()
      revealActiveTab(false)
    })
    tabsObserver.observe(el)
  }
})

onBeforeUnmount(() => {
  window.removeEventListener(TAURI_DROP_EVENT, onTauriDropEvent)
  document.removeEventListener('click', closeTabMenu)
  document.removeEventListener('contextmenu', onDocumentContextMenu)
  document.removeEventListener('keydown', onTabMenuKeydown)
  window.removeEventListener('blur', closeTabMenu)
  window.removeEventListener('resize', closeTabMenu)
  tabsObserver?.disconnect()
  tabsObserver = null
})

const saveText = computed(() => {
  const tab = documents.activeTab
  if (!tab) return ''
  if (tab.saveState === 'saving') return '正在保存…'
  if (tab.saveState === 'conflict') return '检测到外部修改'
  if (tab.snapshot.dirty) return '未保存'
  return '已保存到本地'
})

function format(kind: 'bold' | 'italic' | 'code'): void {
  editorApi.current?.wrapSelection(kind)
}

/** 顶栏元素条：图片需要走文件选择与资源落盘，其余元素直接插入片段。 */
function insertElement(id: string): void {
  if (ui.locked) return
  if (id === 'image') {
    void insertImageElement()
    return
  }
  editorApi.current?.insertSnippet(id)
  // 点击会把焦点留在按钮上，下一帧交还编辑器，插入后的占位文字才处于可编辑选中态
  window.requestAnimationFrame(() => editorApi.current?.focus())
}

function undo(): void {
  editorApi.current?.undo()
}

function redo(): void {
  editorApi.current?.redo()
}

async function resolve(choice: 'reload' | 'overwrite' | 'saveAs'): Promise<void> {
  await documents.resolveConflict(choice)
}
</script>

<template>
  <section class="center-panel">
    <div class="editor-toolbar" data-tauri-drag-region="deep">
      <div
        class="tabs-shell"
        data-tauri-drag-region="false"
        @dragenter="onTabDragEnter"
        @dragover="onTabDragOver"
        @dragleave="onTabDragLeave"
        @drop.prevent="onTabDrop"
      >
        <button
          v-if="tabsOverflow"
          class="tabs-arrow left"
          type="button"
          title="向左滚动标签"
          aria-label="向左滚动标签"
          :disabled="!canScrollLeft"
          @click="scrollTabs(-1)"
        >
          <Icon name="left" :size="11" />
        </button>
        <div
          ref="tabsRef"
          class="doc-tabs"
          :class="{ 'drop-active': tabDropActive }"
          role="tablist"
          aria-label="打开的文档"
          @scroll="onTabsScroll"
          @wheel="onTabsWheel"
        >
          <div
            v-for="tab in documents.tabs"
            :key="tab.snapshot.documentId"
            class="doc-tab"
            :class="{
              active: tab.snapshot.documentId === documents.activeId,
              'tab-dragging': draggedTab === tab.snapshot.documentId,
              'tab-drop-before':
                draggedTab !== tab.snapshot.documentId &&
                tabInsertion?.id === tab.snapshot.documentId &&
                !tabInsertion.after,
              'tab-drop-after':
                draggedTab !== tab.snapshot.documentId &&
                tabInsertion?.id === tab.snapshot.documentId &&
                tabInsertion.after
            }"
            :data-tab-id="tab.snapshot.documentId"
            :draggable="documents.tabs.length > 1"
            @dragstart="beginTabDrag($event, tab.snapshot.documentId)"
            @dragend="endTabDrag"
            role="tab"
            tabindex="0"
            :aria-selected="tab.snapshot.documentId === documents.activeId"
            @click="documents.setActive(tab.snapshot.documentId)"
            @keydown.enter="documents.setActive(tab.snapshot.documentId)"
            @contextmenu.prevent.stop="openTabMenu($event, tab.snapshot.documentId)"
          >
            <span class="md-badge">M↓</span>
            <span class="name" :title="tab.snapshot.relativePath ?? tab.snapshot.title">{{
              tab.snapshot.title
            }}</span>
            <span
              v-if="tab.snapshot.dirty && tab.snapshot.existsOnDisk"
              class="dirty"
              aria-label="未保存"
            />
            <span
              v-if="!tab.snapshot.existsOnDisk"
              class="unsaved-mark"
              title="尚未保存到本地"
              aria-label="未保存到本地"
              >*</span
            >
            <button
              class="close"
              title="关闭标签"
              aria-label="关闭标签"
              @click.stop="closeTabWithConfirm(tab)"
            >
              <Icon name="x" :size="11" />
            </button>
          </div>
        </div>
        <button
          v-if="tabsOverflow"
          class="tabs-arrow right"
          type="button"
          title="向右滚动标签"
          aria-label="向右滚动标签"
          :disabled="!canScrollRight"
          @click="scrollTabs(1)"
        >
          <Icon name="right" :size="11" />
        </button>
        <button
          class="iconbtn small tab-add"
          type="button"
          title="新建文稿"
          aria-label="新建文稿"
          @click="documents.newUntitled()"
        >
          <Icon name="plus" :size="14" />
        </button>
        <span v-if="tabDropActive" class="tabs-drop-hint" aria-hidden="true"> 松开以只读打开 </span>
      </div>

      <template v-if="documents.activeTab">
        <div class="mode-switch" role="group" aria-label="编辑模式">
          <button
            v-for="mode in modes"
            :key="mode.value"
            :class="{ active: ui.mode === mode.value }"
            :title="mode.label"
            @click="ui.setMode(mode.value)"
          >
            <Icon :name="mode.icon" :size="13" />{{ mode.label }}
          </button>
        </div>

        <div v-if="ui.mode === 'live'" class="width-switch" role="group" aria-label="正文宽度">
          <button
            v-for="option in widths"
            :key="option.value"
            :class="{ active: ui.contentWidth === option.value }"
            :title="option.title"
            @click="ui.setContentWidth(option.value)"
          >
            {{ option.label }}
          </button>
        </div>

        <button
          v-if="ui.focusMode"
          class="iconbtn focus-left-toggle"
          :class="{ active: !ui.focusLeftHidden }"
          :title="ui.focusLeftHidden ? '显示元素区' : '隐藏元素区'"
          :aria-label="ui.focusLeftHidden ? '显示元素区' : '隐藏元素区'"
          :aria-pressed="!ui.focusLeftHidden"
          @click="ui.toggleFocusLeftHidden()"
        >
          <Icon name="panel-left" :size="15" />
        </button>

        <button
          class="iconbtn focus-toggle"
          :class="{ active: ui.focusMode }"
          :title="ui.focusMode ? '退出专注模式' : '专注模式'"
          :aria-label="ui.focusMode ? '退出专注模式' : '专注模式'"
          @click="ui.toggleFocus()"
        >
          <Icon name="expand" :size="15" />
          <span v-if="ui.focusMode">退出专注</span>
        </button>

        <button
          class="iconbtn outline-toggle"
          :class="{ active: ui.outlineVisible }"
          :title="ui.outlineVisible ? '隐藏目录' : '显示目录'"
          :aria-label="ui.outlineVisible ? '隐藏目录' : '显示目录'"
          :aria-pressed="ui.outlineVisible"
          @click="ui.toggleOutline()"
        >
          <Icon name="panel-right" :size="15" />
        </button>
      </template>
    </div>

    <div v-if="documents.activeTab" class="formatbar">
      <div
        ref="formatRef"
        class="format-actions"
        role="toolbar"
        aria-label="格式与元素"
        @wheel="onFormatWheel"
      >
        <button title="加粗 (Ctrl B)" aria-label="加粗" :disabled="ui.locked" @click="format('bold')">
          <b>B</b>
        </button>
        <button title="斜体 (Ctrl I)" aria-label="斜体" :disabled="ui.locked" @click="format('italic')">
          <i>I</i>
        </button>
        <button title="行内代码" aria-label="行内代码" :disabled="ui.locked" @click="format('code')">
          `
        </button>
        <span class="sep" />
        <button
          v-for="item in basicElements"
          :key="item.id"
          :title="`插入${item.label}`"
          :aria-label="`插入${item.label}`"
          :disabled="ui.locked"
          @click="insertElement(item.id)"
        >
          <Icon v-if="item.icon" :name="item.icon" :size="14" />
          <span v-else class="glyph">{{ item.glyph }}</span>
        </button>
        <span class="sep" />
        <button
          v-for="item in extendedElements"
          :key="item.id"
          :title="`插入${item.label}`"
          :aria-label="`插入${item.label}`"
          :disabled="ui.locked"
          @click="insertElement(item.id)"
        >
          <Icon v-if="item.icon" :name="item.icon" :size="14" />
          <span v-else class="glyph">{{ item.glyph }}</span>
        </button>
        <span class="sep" />
        <button title="撤销 (Ctrl Z)" aria-label="撤销" :disabled="ui.locked" @click="undo">
          <Icon name="undo" :size="15" />
        </button>
        <button title="重做 (Ctrl Shift Z)" aria-label="重做" :disabled="ui.locked" @click="redo">
          <Icon name="redo" :size="15" />
        </button>
      </div>
      <div class="formatbar-tail">
        <button
          class="lock-toggle"
          :class="{ active: ui.locked }"
          :aria-pressed="ui.locked"
          :title="ui.locked ? '页面已锁定，点击解锁' : '锁定页面：只读，点击内容不再回到源码'"
          @click="toggleLock"
        >
          <Icon :name="ui.locked ? 'lock' : 'unlock'" :size="12" />{{ ui.locked ? '已锁定' : '锁定' }}
        </button>
        <div class="save-area">
          <template v-if="documents.activeTab?.saveState === 'conflict'">
            <button class="conflict-btn" @click="resolve('reload')">重新载入</button>
            <button class="conflict-btn" @click="resolve('overwrite')">覆盖</button>
            <button class="conflict-btn" @click="resolve('saveAs')">另存为</button>
          </template>
          <span v-else class="saved" :class="{ dirty: documents.activeTab?.snapshot.dirty }">
            <Icon :name="documents.activeTab?.snapshot.dirty ? 'pen' : 'check'" :size="12" />{{
              saveText
            }}
          </span>
        </div>
      </div>
    </div>

    <DocumentArea />
    <AiDock />
    <StatusBar />

    <div
      v-if="tabMenuView"
      class="popup tab-menu"
      role="menu"
      aria-label="标签关闭操作"
      :style="{ left: `${tabMenuView.x}px`, top: `${tabMenuView.y}px` }"
      @click.stop
      @contextmenu.prevent
    >
      <button
        type="button"
        role="menuitem"
        :disabled="!tabMenuView.hasLeft"
        @click="runTabMenu('left')"
      >
        关闭左侧标签
      </button>
      <button
        type="button"
        role="menuitem"
        :disabled="!tabMenuView.hasRight"
        @click="runTabMenu('right')"
      >
        关闭右侧标签
      </button>
      <button
        type="button"
        role="menuitem"
        :disabled="!tabMenuView.hasOthers"
        @click="runTabMenu('others')"
      >
        关闭其他标签
      </button>
      <div class="sep" />
      <button type="button" role="menuitem" @click="runTabMenu('all')">关闭全部标签</button>
    </div>
  </section>
</template>

<style scoped>
.focus-toggle {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  width: auto;
  padding: 0 9px;
  font-size: 10px;
  color: var(--soft);
}

.focus-toggle.active {
  border: 1px solid var(--line);
  border-radius: 999px;
  background: var(--card);
  color: var(--text);
}

/* 目录开关：打开时常亮，和状态栏原来的入口保持一致的动作 */
.outline-toggle.active,
.focus-left-toggle.active {
  color: var(--accent);
  background: color-mix(in srgb, var(--accent) 10%, transparent);
}

.save-area {
  display: flex;
  align-items: center;
  gap: 6px;
  white-space: nowrap;
}

.lock-toggle {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 4px 9px;
  border: 1px solid transparent;
  border-radius: 999px;
  font-size: 10px;
  color: var(--muted);
  white-space: nowrap;
  flex-shrink: 0;
}

.lock-toggle:hover {
  color: var(--text);
  background: var(--hover);
}

.lock-toggle.active {
  color: var(--accent);
  border-color: color-mix(in srgb, var(--accent) 32%, var(--line));
  background: color-mix(in srgb, var(--accent) 10%, var(--card));
}

.conflict-btn {
  font-size: 9px;
  color: #8d4436;
  border: 1px solid #e2c3ba;
  border-radius: 4px;
  padding: 2px 6px;
}

.doc-tab {
  position: relative;
}

.doc-tab .unsaved-mark {
  position: absolute;
  top: 1px;
  right: 4px;
  font-size: 14px;
  font-weight: 700;
  line-height: 1;
  color: color-mix(in srgb, var(--accent) 80%, var(--text));
  pointer-events: none;
  user-select: none;
}

.doc-tab[draggable='true'] {
  cursor: grab;
}

.doc-tab.tab-dragging {
  opacity: 0.5;
}

.doc-tab.tab-drop-before::before,
.doc-tab.tab-drop-after::after {
  content: '';
  position: absolute;
  top: 4px;
  bottom: 4px;
  width: 2px;
  background: var(--accent);
  border-radius: 2px;
  pointer-events: none;
}

.doc-tab.tab-drop-before::before {
  left: 0;
}

.doc-tab.tab-drop-after::after {
  right: 0;
}

.doc-tab .close {
  background: none;
}

.doc-tab .close:hover {
  background: var(--hover);
}

.tabs-drop-hint {
  position: absolute;
  inset: 0;
  z-index: 3;
  display: flex;
  align-items: center;
  justify-content: center;
  border-radius: 8px;
  background: color-mix(in srgb, var(--card) 80%, transparent);
  color: var(--accent);
  font-size: 11px;
  letter-spacing: 0.2px;
  pointer-events: none;
}

.tab-menu {
  z-index: 70;
  min-width: 176px;
  -webkit-app-region: no-drag;
}
</style>
