<script setup lang="ts">
/**
 * 左侧栏：元素 / 文件切换，支持点击与拖入正文。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import { useUiStore } from '../stores/ui'
import { useWorkspaceStore, type FlatNode } from '../stores/workspace'
import { useDocumentsStore } from '../stores/documents'
import {
  ELEMENT_SNIPPETS,
  EXTENDED_SNIPPETS,
  MODULE_SNIPPETS,
  importedTemplates,
  importContentTemplate,
  deleteContentTemplate
} from '../editor/snippets'
import { editorApi } from '../lib/editorApi'
import { insertImageElement } from '../lib/actions'
import { snippetGlyph, snippetIcon } from '../editor/elementBadges'
import { formatRecentTime, type RecentItem } from '@shared/recent'
import type { WorkspaceSearchHit } from '@shared/types'
import Icon from '../components/Icon.vue'

const ui = useUiStore()
const workspace = useWorkspaceStore()
const documents = useDocumentsStore()

/** 专注模式只保留元素区，隐藏元素/文件切换 */
const props = defineProps<{ focus?: boolean }>()
const activeTab = computed(() => (props.focus ? 'elements' : ui.leftTab))

/** 收缩态：左侧栏只剩一条图标轨；专注模式不参与收缩 */
const railMode = computed(() => ui.leftCollapsed && !props.focus)

/** 点击图标轨上的页签：展开侧栏并切到对应页 */
function openFromRail(tab: 'elements' | 'files'): void {
  ui.setLeftTab(tab)
  ui.setLeftCollapsed(false)
}

const templateInput = ref<HTMLInputElement | null>(null)

async function importTemplates(event: Event): Promise<void> {
  const input = event.target as HTMLInputElement
  for (const file of Array.from(input.files ?? [])) {
    try {
      if (file.size > 512 * 1024) throw new Error('模板大小上限为 512 KB。')
      const text = await file.text()
      if (!text.trim()) throw new Error('模板为空。')
      importContentTemplate(file.name.replace(/\.(md|markdown|txt)$/i, ''), text)
      if (moduleCollapsed.value) toggleModules()
    } catch (error) {
      ui.toast((error as Error).message || '模板导入失败', 'error')
    }
  }
  input.value = ''
}

function removeTemplate(id: string): void {
  try {
    deleteContentTemplate(id)
  } catch (error) {
    ui.toast((error as Error).message || '删除模板失败', 'error')
  }
}

const fileQuery = ref('')
const newInput = ref<HTMLInputElement | null>(null)

// 「最近」的“几分钟前”需要随时间走动，否则长时间停留时标签会停在旧值
const nowTick = ref(Date.now())
let nowTimer = 0

type PromptMode = 'file' | 'folder' | 'rename'
const prompt = ref<{
  mode: PromptMode
  workspaceId: string
  parent: string
  target?: string
  value: string
} | null>(null)

const ELEMENT_ORDER_KEY = 'moye.elementOrder'
const EXTENDED_ORDER_KEY = 'moye.extendedOrder'
const MODULE_ORDER_KEY = 'moye.moduleOrder'

/** 只接受已知 id，新版本新增的元素自动追加到末尾 */
function readOrder(key: string, fallback: string[]): string[] {
  try {
    const raw = window.localStorage.getItem(key)
    if (!raw) return fallback
    const parsed: unknown = JSON.parse(raw)
    if (!Array.isArray(parsed)) return fallback
    const ids = parsed.filter((id): id is string => typeof id === 'string' && fallback.includes(id))
    return [...ids, ...fallback.filter((id) => !ids.includes(id))]
  } catch {
    return fallback
  }
}

const elementOrder = ref(
  readOrder(
    ELEMENT_ORDER_KEY,
    ELEMENT_SNIPPETS.map((item) => item.id)
  )
)
const extendedOrder = ref(
  readOrder(
    EXTENDED_ORDER_KEY,
    EXTENDED_SNIPPETS.map((item) => item.id)
  )
)
const moduleOrder = ref(
  readOrder(
    MODULE_ORDER_KEY,
    MODULE_SNIPPETS.map((item) => item.id)
  )
)
const headingCollapsed = ref(window.localStorage.getItem('moye.elementsCollapsed') === '1')
// 扩展元素默认收起：使用新键，避免沿用旧版“展开”的历史状态
const EXTENDED_COLLAPSED_KEY = 'moye.extendedCollapsedV3'
const extendedCollapsed = ref(window.localStorage.getItem(EXTENDED_COLLAPSED_KEY) === '1')
const MODULE_COLLAPSED_KEY = 'moye.modulesCollapsedV2'
const moduleCollapsed = ref(window.localStorage.getItem(MODULE_COLLAPSED_KEY) !== '0')
const reorder = ref<{ id: string; target: string | null } | null>(null)

const orderedElements = computed(() =>
  elementOrder.value
    .map((id) => ELEMENT_SNIPPETS.find((item) => item.id === id))
    .filter((item): item is (typeof ELEMENT_SNIPPETS)[number] => Boolean(item))
)
const orderedExtended = computed(() =>
  extendedOrder.value
    .map((id) => EXTENDED_SNIPPETS.find((item) => item.id === id))
    .filter((item): item is (typeof EXTENDED_SNIPPETS)[number] => Boolean(item))
)
const orderedModules = computed(() =>
  moduleOrder.value
    .map((id) => MODULE_SNIPPETS.find((item) => item.id === id))
    .filter((item): item is (typeof MODULE_SNIPPETS)[number] => Boolean(item))
    .concat(importedTemplates.value)
)

function insert(id: string): void {
  if (!documents.activeId) {
    ui.toast('先打开一个文稿，再插入元素', 'warning')
    return
  }
  if (ui.locked) {
    ui.toast('文稿已锁定，解锁后再插入元素', 'warning')
    return
  }
  if (id === 'image') {
    void insertImageElement()
    return
  }
  editorApi.current?.insertSnippet(id)
  // 点击会把焦点留在按钮上，下一帧把焦点交还编辑器，选中状态才会显示
  window.requestAnimationFrame(() => editorApi.current?.focus())
}

function toggleHeading(): void {
  headingCollapsed.value = !headingCollapsed.value
  window.localStorage.setItem('moye.elementsCollapsed', headingCollapsed.value ? '1' : '0')
}

function toggleExtended(): void {
  extendedCollapsed.value = !extendedCollapsed.value
  window.localStorage.setItem(EXTENDED_COLLAPSED_KEY, extendedCollapsed.value ? '1' : '0')
}

function toggleModules(): void {
  moduleCollapsed.value = !moduleCollapsed.value
  window.localStorage.setItem(MODULE_COLLAPSED_KEY, moduleCollapsed.value ? '1' : '0')
}

function startDrag(event: DragEvent, id: string): void {
  event.dataTransfer?.setData('text/plain', id)
  if (event.dataTransfer) event.dataTransfer.effectAllowed = 'copy'
}

/** 拖动排序：只写入专用类型，避免被编辑器当成元素插入 */
function startReorder(event: DragEvent, id: string): void {
  reorder.value = { id, target: null }
  event.dataTransfer?.setData('application/x-mdide-element', id)
  if (event.dataTransfer) event.dataTransfer.effectAllowed = 'move'
}

function onReorderOver(id: string): void {
  if (reorder.value && reorder.value.id !== id) reorder.value.target = id
}

function moveInOrder(listRef: typeof elementOrder, key: string, source: string, target: string): void {
  const list = [...listRef.value]
  const from = list.indexOf(source)
  const to = list.indexOf(target)
  if (from < 0 || to < 0) return
  list.splice(from, 1)
  // 向下拖时插入到目标之后，向上拖时插入到目标之前
  list.splice(to, 0, source)
  listRef.value = list
  window.localStorage.setItem(key, JSON.stringify(list))
}

function finishReorder(targetId: string, kind: 'element' | 'extended' | 'module' = 'element'): void {
  const source = reorder.value?.id
  reorder.value = null
  if (!source || source === targetId) return
  if (kind === 'element') moveInOrder(elementOrder, ELEMENT_ORDER_KEY, source, targetId)
  else if (kind === 'extended') moveInOrder(extendedOrder, EXTENDED_ORDER_KEY, source, targetId)
  else moveInOrder(moduleOrder, MODULE_ORDER_KEY, source, targetId)
}

function endReorder(): void {
  reorder.value = null
}

onMounted(() => {
  // 拖拽在窗口外结束或在别处被取消时，兜底清掉拖动状态，避免顶部工具条一直停在“移到最外层”
  window.addEventListener('dragend', endPathDrag)
  window.addEventListener(TAURI_DROP_EVENT, onTauriSidebarDrop)
  void workspace.load()
  nowTimer = window.setInterval(() => {
    nowTick.value = Date.now()
  }, 60_000)
})

onBeforeUnmount(() => {
  window.removeEventListener('dragend', endPathDrag)
  window.removeEventListener(TAURI_DROP_EVENT, onTauriSidebarDrop)
  window.clearInterval(nowTimer)
})

let searchTimer = 0
function onFileSearch(): void {
  window.clearTimeout(searchTimer)
  searchTimer = window.setTimeout(() => {
    void workspace.search(fileQuery.value)
  }, 220)
}

function openFile(workspaceId: string, relativePath: string): void {
  void workspace.openFile(workspaceId, relativePath).catch((error: Error) => ui.toast(error.message, 'error'))
}

const IMAGE_EXTENSIONS = new Set(['png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'svg', 'avif'])

function isImageRow(ext?: string): boolean {
  return Boolean(ext && IMAGE_EXTENSIONS.has(ext.toLowerCase()))
}

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

/** 图片在弹层中预览，文本仍按文稿打开 */
async function openTreeNode(row: FlatNode): Promise<void> {
  if (!isImageRow(row.ext)) {
    openFile(row.workspaceId, row.relativePath)
    return
  }
  try {
    const data = await window.api.workspace.imagePreview(row.relativePath, row.workspaceId)
    ui.openImage(data.dataUrl, data.name, `${data.mime} · ${formatSize(data.size)}`)
  } catch (error) {
    ui.toast((error as Error).message || '图片预览失败', 'error')
  }
}

async function openSearchHit(hit: WorkspaceSearchHit): Promise<void> {
  const workspaceId = hit.workspaceId ?? workspace.activeId
  if (!workspaceId) return
  await workspace.openFile(workspaceId, hit.relativePath)
  const text = await window.api.workspace.readFile(hit.relativePath, workspaceId).catch(() => '')
  const offset = text
    .split('\n')
    .slice(0, hit.line - 1)
    .join('\n').length
  editorApi.current?.revealOffset(offset)
}

/** 切换「最近 / 全部文件」视图；切换时收起尚未提交的新建输入。 */
function switchScope(scope: 'recent' | 'tree'): void {
  prompt.value = null
  workspace.setFileScope(scope)
  // 「最近」按磁盘修改时间排序，切回来时重新扫描一次，避免显示过期时间
  if (scope === 'recent') void workspace.load()
}

async function openRecentItem(item: RecentItem): Promise<void> {
  try {
    if (item.kind === 'draft' && item.documentId) {
      await documents.restoreRecovery(item.documentId)
      return
    }
    const activeId = workspace.info?.workspaceId
    if (item.relativePath && activeId) await workspace.openFile(activeId, item.relativePath)
  } catch (error) {
    ui.toast((error as Error).message || '打开文稿失败', 'error')
  }
}

/** 「最近」副行的位置说明：未关联工作区的草稿单独标注，避免误以为在根目录。 */
function recentLocation(item: RecentItem): string {
  if (item.parent) return item.parent
  return item.kind === 'draft' && !item.relativePath ? '本地草稿' : '根目录'
}

/** 删除「最近」中的记录：草稿只丢弃未保存内容，磁盘文稿仍走回收站流程。 */
async function removeRecentItem(item: RecentItem): Promise<void> {
  if (item.kind !== 'draft' || !item.documentId) {
    const activeId = workspace.info?.workspaceId
    if (item.relativePath && activeId) await removeFile(activeId, item.relativePath)
    return
  }
  const documentId = item.documentId
  const confirmed = await ui.askConfirm({
    title: '删除未保存草稿',
    message: item.relativePath
      ? `将丢弃《${item.title}》尚未保存的修改，磁盘上的原文件不受影响，之后也不会再提示恢复。确定继续？`
      : `将丢弃《${item.title}》的全部内容，之后也不会再提示恢复。确定继续？`,
    confirmText: '删除',
    danger: true
  })
  if (!confirmed) return
  try {
    await documents.discardRecovery(documentId)
    ui.toast('已删除未保存草稿', 'success')
  } catch (error) {
    ui.toast((error as Error).message || '删除草稿失败', 'error')
  }
}

function beginCreate(mode: 'file' | 'folder'): void {
  const activeId = workspace.activeId
  if (!activeId) {
    ui.toast('请先打开一个工作目录', 'warning')
    return
  }
  prompt.value = { mode, workspaceId: activeId, parent: '', value: '' }
  void nextTick(() => newInput.value?.focus())
}

function beginRename(row: FlatNode): void {
  prompt.value = {
    mode: 'rename',
    workspaceId: row.workspaceId,
    parent: workspace.dirname(row.relativePath),
    target: row.relativePath,
    value: row.relativePath.split('/').pop() ?? ''
  }
  void nextTick(() => newInput.value?.focus())
}

async function confirmPrompt(): Promise<void> {
  const value = prompt.value
  if (!value) return
  const name = value.value.trim()
  if (!name) {
    prompt.value = null
    return
  }
  try {
    if (value.mode === 'file') await workspace.createFile(value.workspaceId, value.parent, name)
    else if (value.mode === 'folder') await workspace.createFolder(value.workspaceId, value.parent, name)
    else if (value.target) await workspace.rename(value.workspaceId, value.target, name)
  } catch (error) {
    ui.toast((error as Error).message, 'error')
  } finally {
    prompt.value = null
  }
}

async function removeFile(workspaceId: string, relativePath: string): Promise<void> {
  const confirmed = await ui.askConfirm({
    title: '删除文件',
    message: `将把 ${relativePath} 移入回收站或应用恢复区，可从系统中恢复。确定继续？`,
    confirmText: '删除',
    danger: true
  })
  if (!confirmed) return
  try {
    const openTab = documents.tabs.find(
      (tab) => tab.snapshot.relativePath === relativePath && tab.snapshot.workspaceId === workspaceId
    )
    if (openTab) {
      await documents.close(openTab.snapshot.documentId, true)
      // 文稿已被删除，关闭时留下的未保存草稿也一并丢弃，避免下次提示恢复一个不存在的文件
      await documents.discardRecovery(openTab.snapshot.documentId)
    }
    await workspace.remove(workspaceId, relativePath)
  } catch (error) {
    ui.toast((error as Error).message, 'error')
  }
}

async function switchWorkspace(): Promise<void> {
  try {
    await workspace.openDialog()
  } catch (error) {
    ui.toast((error as Error).message, 'error')
  }
}

/** 选择一个目录追加到工作目录列表 */
async function addWorkspaceRoot(): Promise<void> {
  try {
    await workspace.addRootDialog()
  } catch (error) {
    ui.toast((error as Error).message || '添加工作目录失败', 'error')
  }
}

/** 从侧栏移除一个工作目录（只取消显示，不删除磁盘文件） */
async function removeWorkspaceRoot(row: FlatNode): Promise<void> {
  const confirmed = await ui.askConfirm({
    title: '移除工作目录',
    message: `将把「${row.name}」从侧栏移除，磁盘上的文件不受影响。确定继续？`,
    confirmText: '移除'
  })
  if (!confirmed) return
  try {
    await workspace.removeRoot(row.workspaceId)
  } catch (error) {
    ui.toast((error as Error).message || '移除工作目录失败', 'error')
  }
}

/* --------------------------- 拖放移动文件 --------------------------- */

/** 正在拖动的条目；null 表示当前没有拖动文件 */
const dragPath = ref<string | null>(null)
/** 拖动条目所属的工作目录 */
const dragRoot = ref<string | null>(null)
/** 高亮中的目标目录；空串代表目标工作目录的根目录 */
const dropTarget = ref<string | null>(null)
/** 目标目录所属的工作目录 */
const dropRoot = ref<string | null>(null)
/** 指针当前停留的行（workspaceId::relativePath），用来提示「放在这里会进入这一行所属目录」 */
const hoverRow = ref<string | null>(null)
/** 根目录落点位于列表顶部还是底部 */
const rootEdge = ref<'top' | 'bottom' | null>(null)
/** 是否有外部文件夹正被拖入侧栏 */
const externalDrop = ref(false)

function rowKey(row: FlatNode): string {
  return `${row.workspaceId}::${row.relativePath}`
}

function startPathDrag(event: DragEvent, row: FlatNode): void {
  dragPath.value = row.relativePath
  dragRoot.value = row.workspaceId
  dropTarget.value = null
  dropRoot.value = null
  hoverRow.value = null
  rootEdge.value = null
  // 用专用类型承载路径，避免被编辑器当成待插入的文本
  event.dataTransfer?.setData('application/x-mdide-path', row.relativePath)
  if (event.dataTransfer) event.dataTransfer.effectAllowed = 'move'
}

function endPathDrag(): void {
  dragPath.value = null
  dragRoot.value = null
  dropTarget.value = null
  dropRoot.value = null
  hoverRow.value = null
  rootEdge.value = null
}

/** 目标目录能否接收当前拖动项：同一工作目录内，不能是自己、自己的子目录或当前所在目录 */
function canDropInto(workspaceId: string, targetDir: string): boolean {
  const source = dragPath.value
  const sourceRoot = dragRoot.value
  if (!source || !sourceRoot) return false
  if (sourceRoot !== workspaceId) return false
  if (source === targetDir) return false
  if (targetDir.startsWith(`${source}/`)) return false
  return workspace.dirname(source) !== targetDir
}

/** 行对应的接收目录：根目录行与目录行是自己，文件行是它所在目录（整个展开区都能落） */
function dropDirForRow(row: FlatNode): string {
  if (row.kind === 'root' || row.kind === 'directory') return row.relativePath
  return workspace.dirname(row.relativePath)
}

function onRowDragOver(event: DragEvent, row: FlatNode): void {
  // 外部文件夹拖入时统一按「添加工作目录」处理，不进入内部移动逻辑
  if (isExternalFileDrag(event)) {
    onSidebarDragOver(event)
    return
  }
  const targetDir = dropDirForRow(row)
  if (!canDropInto(row.workspaceId, targetDir)) return
  event.preventDefault()
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
  dropTarget.value = targetDir
  dropRoot.value = row.workspaceId
  hoverRow.value = rowKey(row)
  rootEdge.value = null
}

function onRowDrop(event: DragEvent, row: FlatNode): void {
  if (isExternalFileDrag(event)) {
    void onSidebarDrop(event)
    return
  }
  void dropInto(row.workspaceId, dropDirForRow(row))
}

/** 最外层落点只在列表顶部与底部出现，落点是拖动项所属目录的根 */
function onRootDragOver(event: DragEvent, edge: 'top' | 'bottom'): void {
  if (isExternalFileDrag(event)) {
    onSidebarDragOver(event)
    return
  }
  const sourceRoot = dragRoot.value
  if (!sourceRoot) return
  const targetDir = ''
  if (dragPath.value === '' || workspace.dirname(dragPath.value ?? '') === '') return
  event.preventDefault()
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
  dropTarget.value = targetDir
  dropRoot.value = sourceRoot
  hoverRow.value = null
  rootEdge.value = edge
}

function onRootDrop(event: DragEvent): void {
  if (isExternalFileDrag(event)) {
    void onSidebarDrop(event)
    return
  }
  dropAtRoot()
}

async function dropInto(workspaceId: string, targetDir: string): Promise<void> {
  const source = dragPath.value
  const canDrop = canDropInto(workspaceId, targetDir)
  endPathDrag()
  if (!source || !canDrop) return
  try {
    await workspace.move(workspaceId, source, targetDir)
  } catch (error) {
    ui.toast((error as Error).message || '移动失败', 'error')
  }
}

/** 顶部/底部「移到最外层」落点：目标始终是拖动项所属目录的根 */
function dropAtRoot(): void {
  const root = dropRoot.value ?? dragRoot.value
  if (root) void dropInto(root, '')
}

/** 目录显示名，用于搜索结果里区分不同工作目录 */
function rootName(workspaceId?: string): string {
  if (!workspaceId) return ''
  return (
    workspace.roots.find((entry) => entry.workspace.workspaceId === workspaceId)?.workspace.name ?? ''
  )
}

/** 打开当前活动目录的资源管理器位置 */
function openActiveFolder(): void {
  const id = workspace.info?.workspaceId
  if (id) void openFolderInSystem(id, '')
}

/* ----------------------- 拖入外部文件夹作为目录 ---------------------- */

function isExternalFileDrag(event: DragEvent): boolean {
  return Array.from(event.dataTransfer?.types ?? []).includes('Files')
}

function onSidebarDragOver(event: DragEvent): void {
  if (!isExternalFileDrag(event)) return
  event.preventDefault()
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy'
  externalDrop.value = true
}

function onSidebarDragLeave(event: DragEvent): void {
  const next = event.relatedTarget as Node | null
  if (next && (event.currentTarget as HTMLElement).contains(next)) return
  // 外部拖拽离开时 dataTransfer 可能已被清空，这里不再校验类型，直接收起提示
  externalDrop.value = false
}

/** 把拖入的文件夹追加为工作目录；不复制文件，只引用原路径 */
async function onSidebarDrop(event: DragEvent): Promise<void> {
  if (!isExternalFileDrag(event)) return
  event.preventDefault()
  externalDrop.value = false
  const files = Array.from(event.dataTransfer?.files ?? [])
  for (const file of files) {
    let path = ''
    try {
      path = window.api.app.pathForFile(file)
    } catch {
      // 非真实文件（如页面内合成的拖拽项）拿不到本地路径，直接跳过
      continue
    }
    if (!path) continue
    try {
      await workspace.addRoot(path)
    } catch (error) {
      ui.toast((error as Error).message || '添加工作目录失败', 'error')
    }
  }
}

const TAURI_DROP_EVENT = 'moye:tauri-drop'

/** Tauri 系统拖放桥：把拖入文件区的文件夹追加为工作目录 */
async function onTauriSidebarDrop(event: Event): Promise<void> {
  const detail = (event as CustomEvent<{ type: string; paths: string[]; position: { x: number; y: number } }>)
    .detail
  if (!detail) return
  const section = document.querySelector<HTMLElement>('.files-section')
  const rect = section?.getBoundingClientRect()
  const ratio = window.devicePixelRatio || 1
  const x = detail.position.x / ratio
  const y = detail.position.y / ratio
  const inside = Boolean(rect && x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom)
  if (detail.type === 'leave') {
    externalDrop.value = false
    return
  }
  if (!inside) {
    if (detail.type === 'drop') externalDrop.value = false
    return
  }
  if (detail.type === 'enter' || detail.type === 'over') {
    externalDrop.value = true
    return
  }
  if (detail.type === 'drop') {
    externalDrop.value = false
    for (const path of detail.paths) {
      try {
        await workspace.addRoot(path)
      } catch (error) {
        ui.toast((error as Error).message || '添加工作目录失败', 'error')
      }
    }
  }
}

/** 在系统资源管理器中选中文件 */
async function revealFile(row: FlatNode): Promise<void> {
  try {
    await workspace.reveal(row.workspaceId, row.relativePath)
  } catch (error) {
    ui.toast((error as Error).message || '无法打开文件所在位置', 'error')
  }
}

/** 在系统资源管理器中打开目录（空串为对应工作目录的根目录） */
async function openFolderInSystem(workspaceId: string, relativePath: string): Promise<void> {
  try {
    await workspace.openFolder(workspaceId, relativePath)
  } catch (error) {
    ui.toast((error as Error).message || '无法打开所在目录', 'error')
  }
}
</script>

<template>
  <aside class="left-panel" :class="{ rail: railMode }">
    <template v-if="railMode">
      <button
        class="rail-btn rail-expand"
        title="展开侧栏"
        aria-label="展开侧栏"
        @click="ui.setLeftCollapsed(false)"
      >
        <Icon name="right" :size="15" />
      </button>
      <span class="rail-line" />
      <button
        class="rail-btn"
        :class="{ active: ui.leftTab === 'elements' }"
        title="元素"
        aria-label="元素"
        @click="openFromRail('elements')"
      >
        <Icon name="blocks" :size="16" />
      </button>
      <button
        class="rail-btn"
        :class="{ active: ui.leftTab === 'files' }"
        title="文件"
        aria-label="文件"
        @click="openFromRail('files')"
      >
        <Icon name="folder" :size="16" />
      </button>
    </template>

    <div v-if="!focus && !railMode" class="panel-top">
      <div class="switcher" role="tablist" aria-label="侧栏内容">
        <button
          role="tab"
          :aria-selected="ui.leftTab === 'elements'"
          :class="{ selected: ui.leftTab === 'elements' }"
          @click="ui.setLeftTab('elements')"
        >
          <Icon name="blocks" :size="15" />元素
        </button>
        <button
          role="tab"
          :aria-selected="ui.leftTab === 'files'"
          :class="{ selected: ui.leftTab === 'files' }"
          @click="ui.setLeftTab('files')"
        >
          <Icon name="folder" :size="15" />文件
        </button>
      </div>
      <button
        class="panel-collapse"
        title="收起侧栏"
        aria-label="收起侧栏"
        @click="ui.setLeftCollapsed(true)"
      >
        <Icon name="left" :size="14" />
      </button>
    </div>

    <!-- 专注模式没有页签栏：留一行标题 + 隐藏按钮，正文可以完全铺开 -->
    <div v-if="focus && !railMode" class="panel-top focus-panel-top">
      <span class="focus-panel-title"><Icon name="blocks" :size="14" />元素</span>
      <button
        class="panel-collapse"
        title="隐藏元素区"
        aria-label="隐藏元素区"
        @click="ui.setFocusLeftHidden(true)"
      >
        <Icon name="x" :size="13" />
      </button>
    </div>

    <section v-if="!railMode && activeTab === 'elements'">
      <div class="side-heading collapsible">
        <button
          class="heading-toggle"
          :aria-expanded="!headingCollapsed"
          aria-controls="element-grid"
          @click="toggleHeading"
        >
          <Icon :name="headingCollapsed ? 'right' : 'down'" :size="10" />
          基础元素
        </button>
        <span>拖放或点击插入</span>
      </div>
      <div v-show="!headingCollapsed" id="element-grid" class="element-grid">
        <div
          v-for="item in orderedElements"
          :key="item.id"
          class="element-cell"
          :class="{ 'drop-target': reorder?.target === item.id, sorting: reorder?.id === item.id }"
          draggable="true"
          @dragstart="startDrag($event, item.id)"
          @dragend="endReorder"
          @dragover.prevent="onReorderOver(item.id)"
          @drop.prevent.stop="finishReorder(item.id)"
        >
          <button
            class="element-tile"
            :aria-label="`插入${item.label}`"
            :title="`点击或拖动插入${item.label}`"
            @click="insert(item.id)"
          >
            <span v-if="snippetGlyph(item)" class="glyph">{{ snippetGlyph(item) }}</span>
            <Icon v-else :name="snippetIcon(item)" :size="15" />
            <span class="label">{{ item.label }}</span>
          </button>
          <span
            class="reorder-grip"
            draggable="true"
            title="拖动调整顺序"
            aria-label="拖动调整顺序"
            @dragstart.stop="startReorder($event, item.id)"
            @click.stop
            >⠿</span
          >
        </div>
      </div>

      <div class="side-heading section-space collapsible">
        <button
          class="heading-toggle"
          :aria-expanded="!extendedCollapsed"
          aria-controls="extended-list"
          @click="toggleExtended"
        >
          <Icon :name="extendedCollapsed ? 'right' : 'down'" :size="10" />
          扩展元素
        </button>
      </div>
      <div v-show="!extendedCollapsed" id="extended-list" class="element-grid">
        <div
          v-for="item in orderedExtended"
          :key="item.id"
          class="element-cell"
          :class="{ 'drop-target': reorder?.target === item.id, sorting: reorder?.id === item.id }"
          @dragover.prevent="onReorderOver(item.id)"
          @drop.prevent.stop="finishReorder(item.id, 'extended')"
        >
          <button
            class="element-tile"
            draggable="true"
            :title="`点击或拖动插入${item.label}`"
            @click="insert(item.id)"
            @dragstart="startDrag($event, item.id)"
            @dragend="endReorder"
          >
            <span v-if="snippetGlyph(item)" class="glyph">{{ snippetGlyph(item) }}</span>
            <Icon v-else :name="snippetIcon(item)" :size="15" />
            <span class="label">{{ item.label }}</span>
          </button>
          <span
            class="reorder-grip"
            draggable="true"
            title="拖动调整顺序"
            aria-label="拖动调整顺序"
            @dragstart.stop="startReorder($event, item.id)"
            @click.stop
            >⠿</span
          >
        </div>
      </div>

      <div class="side-heading section-space collapsible">
        <button
          class="heading-toggle"
          :aria-expanded="!moduleCollapsed"
          aria-controls="module-list"
          @click="toggleModules"
        >
          <Icon :name="moduleCollapsed ? 'right' : 'down'" :size="10" />
          内容模板
        </button>
        <button class="textbtn" @click="templateInput?.click()">导入模板</button>
        <input
          ref="templateInput"
          type="file"
          accept=".md,.markdown,.txt"
          multiple
          hidden
          @change="importTemplates"
        />
      </div>
      <div v-show="!moduleCollapsed" id="module-list" class="module-list">
        <div
          v-for="item in orderedModules"
          :key="item.id"
          class="module-cell"
          :class="{ 'drop-target': reorder?.target === item.id, sorting: reorder?.id === item.id }"
          @dragover.prevent="onReorderOver(item.id)"
          @drop.prevent.stop="finishReorder(item.id, 'module')"
        >
          <button
            class="module-button"
            draggable="true"
            :title="`点击或拖动插入${item.label}`"
            @click="insert(item.id)"
            @dragstart="startDrag($event, item.id)"
            @dragend="endReorder"
          >
            <span class="module-icon">
              <span v-if="item.id === 'math'" class="math-icon">ƒ</span>
              <Icon v-else :name="item.icon ?? (item.id === 'mermaid' ? 'workflow' : 'file')" :size="15" />
            </span>
            <span
              >{{ item.label }}<small>{{ item.description }}</small></span
            >
          </button>
          <button
            v-if="item.id.startsWith('imported-')"
            type="button"
            class="template-delete iconbtn"
            :aria-label="'删除模板 ' + item.label"
            @click.stop="removeTemplate(item.id)"
          >
            <Icon name="x" :size="12" />
          </button>
          <span
            v-else
            class="reorder-grip"
            draggable="true"
            title="拖动调整顺序"
            aria-label="拖动调整顺序"
            @dragstart.stop="startReorder($event, item.id)"
            @click.stop
            >⠿</span
          >
        </div>
      </div>
    </section>

    <section
      v-else-if="!railMode"
      class="files-section"
      :class="{ 'external-drop': externalDrop }"
      @dragover="onSidebarDragOver"
      @dragleave="onSidebarDragLeave"
      @drop.prevent="onSidebarDrop"
    >
      <div v-if="externalDrop" class="sidebar-drop-hint">
        <Icon name="folder-plus" :size="18" />
        <span>松开即可添加为工作目录<small>只引用原文件夹，不复制文件</small></span>
      </div>

      <div class="folder-row">
        <Icon name="folder-open" :size="14" />
        <b>
          工作目录<span v-if="workspace.roots.length" class="folder-count">{{ workspace.roots.length }}</span>
        </b>
        <span class="folder-actions">
          <button
            v-if="workspace.info"
            class="iconbtn small"
            title="在资源管理器中打开当前工作目录"
            aria-label="在资源管理器中打开当前工作目录"
            @click="openActiveFolder"
          >
            <Icon name="external-link" :size="13" />
          </button>
          <button
            class="iconbtn small"
            title="添加文件夹到工作目录"
            aria-label="添加文件夹到工作目录"
            @click="addWorkspaceRoot"
          >
            <Icon name="folder-plus" :size="14" />
          </button>
        </span>
      </div>

      <div class="searchbox">
        <Icon name="search" :size="14" />
        <input
          v-model="fileQuery"
          placeholder="搜索文件或内容…"
          aria-label="搜索文件"
          @input="onFileSearch"
        />
      </div>

      <div v-if="!workspace.info" class="empty-state">
        <Icon name="folder" :size="24" />
        <p>打开或拖入一个文件夹，开始整理文稿</p>
        <button class="ghostbtn" @click="switchWorkspace">选择目录</button>
      </div>

      <template v-else>
        <div class="scope-switch" role="tablist" aria-label="文件视图">
          <button
            role="tab"
            :aria-selected="workspace.fileScope === 'recent'"
            :class="{ selected: workspace.fileScope === 'recent' }"
            @click="switchScope('recent')"
          >
            <Icon name="history" :size="12" />最近
          </button>
          <button
            role="tab"
            :aria-selected="workspace.fileScope === 'tree'"
            :class="{ selected: workspace.fileScope === 'tree' }"
            @click="switchScope('tree')"
          >
            <Icon name="folder" :size="12" />全部文件
          </button>
        </div>

        <div v-if="!workspace.searchQuery && workspace.fileScope === 'recent'" class="recent-list">
          <div class="side-heading">
            最近编辑<span>{{ workspace.recentItems.length }} 篇</span>
          </div>
          <div
            v-for="item in workspace.recentItems"
            :key="item.key"
            class="recent-row"
            :class="{
              active:
                item.relativePath &&
                documents.activeTab?.snapshot.relativePath === item.relativePath &&
                documents.activeTab?.snapshot.workspaceId === workspace.info?.workspaceId
            }"
            :title="item.relativePath ?? item.title"
            @click="openRecentItem(item)"
          >
            <Icon :name="item.kind === 'draft' ? 'history' : 'file'" :size="12" />
            <span class="recent-main">
              <span class="label">{{ item.title }}</span>
              <small>{{ recentLocation(item) }} · {{ formatRecentTime(item.editedAt, nowTick) }}</small>
            </span>
            <span v-if="item.unsaved" class="recent-badge">未保存</span>
            <span class="row-actions" @click.stop>
              <button title="删除" aria-label="删除" @click="removeRecentItem(item)">
                <Icon name="trash" :size="12" />
              </button>
            </span>
          </div>
          <p v-if="!workspace.recentItems.length" class="tree-empty">还没有最近编辑的文稿</p>
        </div>

        <div v-else-if="!workspace.searchQuery" class="tree">
          <div
            class="tree-actions"
            :class="{ 'is-dragging': Boolean(dragPath), 'drop-root': dropTarget === '' && rootEdge === 'top' }"
            @dragover.stop="onRootDragOver($event, 'top')"
            @drop.prevent.stop="onRootDrop"
          >
            <button
              class="textbtn"
              :title="workspace.info ? `在 ${workspace.info.name} 中新建文稿` : '新建文稿'"
              @click="beginCreate('file')"
            >
              + 新建文稿
            </button>
            <button
              class="textbtn"
              :title="workspace.info ? `在 ${workspace.info.name} 中新建目录` : '新建目录'"
              @click="beginCreate('folder')"
            >
              + 新建目录
            </button>
          </div>
          <template v-for="row in workspace.visibleRows" :key="rowKey(row)">
            <div
              v-if="row.kind === 'root'"
              class="tree-root"
              :class="{
                'is-current': row.workspaceId === workspace.activeId,
                'drop-into': dropTarget === '' && dropRoot === row.workspaceId && hoverRow === rowKey(row),
                'drop-hover': hoverRow === rowKey(row) && dropRoot !== row.workspaceId
              }"
              @dragover.stop="onRowDragOver($event, row)"
              @drop.prevent.stop="onRowDrop($event, row)"
              @click="workspace.toggleRoot(row.workspaceId)"
            >
              <Icon
                :name="workspace.collapsedRoots.has(row.workspaceId) ? 'right' : 'down'"
                :size="10"
              />
              <Icon
                :name="workspace.collapsedRoots.has(row.workspaceId) ? 'folder' : 'folder-open'"
                :size="13"
              />
              <span class="label" :title="row.rootPath">{{ row.name }}</span>
              <span v-if="row.workspaceId === workspace.activeId" class="root-badge">当前</span>
              <span class="row-actions" @click.stop>
                <button
                  title="设为当前工作目录"
                  aria-label="设为当前工作目录"
                  @click="workspace.setActiveRoot(row.workspaceId)"
                >
                  <Icon name="check-circle" :size="12" />
                </button>
                <button
                  title="在资源管理器中打开"
                  aria-label="在资源管理器中打开"
                  @click="openFolderInSystem(row.workspaceId, '')"
                >
                  <Icon name="external-link" :size="12" />
                </button>
                <button title="移除工作目录" aria-label="移除工作目录" @click="removeWorkspaceRoot(row)">
                  <Icon name="x" :size="12" />
                </button>
              </span>
            </div>
            <div
              v-else-if="row.kind === 'directory'"
              class="tree-row"
              :class="{
                'drop-into': dropTarget === row.relativePath && dropRoot === row.workspaceId,
                'drop-hover':
                  hoverRow === rowKey(row) &&
                  !(dropTarget === row.relativePath && dropRoot === row.workspaceId),
                'drag-source': dragPath === row.relativePath && dragRoot === row.workspaceId
              }"
              :style="{ paddingLeft: `${6 + row.depth * 13}px` }"
              draggable="true"
              @dragstart.stop="startPathDrag($event, row)"
              @dragend="endPathDrag"
              @dragover.stop="onRowDragOver($event, row)"
              @drop.prevent.stop="onRowDrop($event, row)"
              @click="workspace.toggle(row.workspaceId, row.relativePath)"
            >
              <Icon
                :name="workspace.isExpanded(row.workspaceId, row.relativePath) ? 'down' : 'right'"
                :size="10"
              />
              <Icon
                :name="workspace.isExpanded(row.workspaceId, row.relativePath) ? 'folder-open' : 'folder'"
                :size="13"
              />
              <span class="label">{{ row.name }}</span>
              <span class="row-actions" @click.stop>
                <button
                  title="在资源管理器中打开"
                  aria-label="在资源管理器中打开"
                  @click="openFolderInSystem(row.workspaceId, row.relativePath)"
                >
                  <Icon name="external-link" :size="12" />
                </button>
              </span>
            </div>
            <div
              v-else
              class="tree-row"
              :class="{
                active:
                  documents.activeTab?.snapshot.relativePath === row.relativePath &&
                  documents.activeTab?.snapshot.workspaceId === row.workspaceId,
                'drop-hover': hoverRow === rowKey(row),
                'drag-source': dragPath === row.relativePath && dragRoot === row.workspaceId
              }"
              :style="{ paddingLeft: `${8 + row.depth * 13}px` }"
              draggable="true"
              @dragstart.stop="startPathDrag($event, row)"
              @dragend="endPathDrag"
              @dragover.stop="onRowDragOver($event, row)"
              @drop.prevent.stop="onRowDrop($event, row)"
              @click="openTreeNode(row)"
            >
              <Icon :name="isImageRow(row.ext) ? 'image' : 'file'" :size="12" />
              <span class="label">{{ row.name }}</span>
              <span class="row-actions" @click.stop>
                <button
                  title="在资源管理器中显示"
                  aria-label="在资源管理器中显示"
                  @click="revealFile(row)"
                >
                  <Icon name="external-link" :size="12" />
                </button>
                <button title="重命名" aria-label="重命名" @click="beginRename(row)">
                  <Icon name="pen" :size="12" />
                </button>
                <button title="删除" aria-label="删除" @click="removeFile(row.workspaceId, row.relativePath)">
                  <Icon name="trash" :size="12" />
                </button>
              </span>
            </div>
          </template>
          <p v-if="!workspace.visibleRows.length" class="tree-empty">没有匹配的文件</p>
          <div
            class="tree-drop-end"
            :class="{
              'is-dragging': Boolean(dragPath),
              'drop-root': dropTarget === '' && rootEdge === 'bottom'
            }"
            @dragover.stop="onRootDragOver($event, 'bottom')"
            @drop.prevent.stop="onRootDrop"
          >
            <span>移到最外层</span>
          </div>
        </div>

        <div v-else class="search-results">
          <div class="side-heading">
            搜索结果<span>{{ workspace.searchResults.length }} 处</span>
          </div>
          <button
            v-for="(hit, index) in workspace.searchResults"
            :key="`${hit.workspaceId}-${hit.relativePath}-${index}`"
            class="search-hit"
            @click="openSearchHit(hit)"
          >
            <b>{{ rootName(hit.workspaceId) }} / {{ hit.relativePath }} · 第 {{ hit.line }} 行</b>
            <small>{{ hit.excerpt }}</small>
          </button>
          <p v-if="!workspace.searchResults.length" class="tree-empty">没有找到匹配内容</p>
        </div>
      </template>

      <div class="sidebar-tip">
        <Icon name="harddrive" :size="15" />
        <div>本地文件，随时可用<small>文稿保存在你的设备中，AI 只在授权范围内读取</small></div>
      </div>
    </section>

    <div v-if="prompt && !railMode" class="inline-prompt" @keydown.stop>
      <label>{{
        prompt.mode === 'file' ? '新建文稿' : prompt.mode === 'folder' ? '新建目录' : '重命名'
      }}</label>
      <input
        ref="newInput"
        v-model="prompt.value"
        :placeholder="prompt.mode === 'file' ? '名称.md' : '名称'"
        @keydown.enter.prevent="confirmPrompt"
        @keydown.esc.prevent="prompt = null"
      />
      <div class="inline-actions">
        <button class="textbtn" @click="prompt = null">取消</button>
        <button class="darkbtn" @click="confirmPrompt">确定</button>
      </div>
    </div>

    <div v-if="!railMode" class="left-footer">
      <button @click="ui.modal = 'providers'"><Icon name="sparkles" :size="14" />模型服务</button>
      <button @click="ui.modal = 'appearance'"><Icon name="settings" :size="14" />偏好设置</button>
    </div>
  </aside>
</template>

<style scoped>
.searchbox input:focus-visible {
  outline: none;
}

/* 专注模式的元素区标题行：高度与页签栏接近，右侧是隐藏按钮 */
.focus-panel-top {
  flex: none;
  height: 32px;
  margin-bottom: 2px;
}

.focus-panel-title {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  flex: 1;
  min-width: 0;
  font-size: 11.5px;
  font-weight: 600;
  color: var(--soft);
}

.template-delete {
  position: absolute;
  right: 4px;
  top: 4px;
  width: 22px;
  height: 22px;
}
</style>
