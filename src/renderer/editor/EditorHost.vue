<script setup lang="ts">
/**
 * 编辑器宿主：负责 CodeMirror 生命周期、与 Store 双向同步、主进程桥接与拖放。
 */
import { computed, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'
import { useDocumentsStore } from '../stores/documents'
import { useSettingsStore } from '../stores/settings'
import { useAgentStore } from '../stores/agent'
import { useUiStore } from '../stores/ui'
import { useWorkspaceStore } from '../stores/workspace'
import { EditorController } from './createEditor'
import SelectionMenu from './SelectionMenu.vue'
import EmojiPicker from './EmojiPicker.vue'
import { editorApi } from '../lib/editorApi'
import { imageFileToDataUrl, insertImageElement, copyImageToClipboard } from '../lib/actions'
import { resolveArticleTypography } from '@shared/docTheme'
import {
  buildRichCopy,
  expandSelectionOverTables,
  htmlTablesToMarkdown,
  inlineTableStyles,
  isMarkdownTableSource
} from './richClipboard'

type ContextAction =
  | 'mark'
  | 'bold'
  | 'italic'
  | 'underline'
  | 'strike'
  | 'code'
  | 'link'
  | 'clear'
  | 'cut'
  | 'copy'
  | 'paste'
  | 'selectAll'
  | 'copyImage'
  | 'cutImage'

/** 右键点中的图片：地址用于写剪贴板，源码区间用于剪切。 */
interface MenuImage {
  src: string
  from: number
  to: number
  block: boolean
}

/**
 * 计算剪切独立成行图片时要删掉的区间。
 * 图片行连同自己的换行一起删；若前后都是空行，再收掉图片前的那条空行，
 * 避免正文里留下连续两个空行。
 */
function blockImageCutRange(text: string, from: number, to: number): { from: number; to: number } {
  let start = from
  let end = to
  if (text[end] === '\n') end += 1
  else if (start > 0 && text[start - 1] === '\n') start -= 1
  if (start === 0) return { from: start, to: end }
  const beforeStart = text.lastIndexOf('\n', start - 2) + 1
  const beforeLine = text.slice(beforeStart, start)
  const nextBreak = text.indexOf('\n', end)
  const nextLine = text.slice(end, nextBreak < 0 ? text.length : nextBreak)
  if (!beforeLine.trim() && !nextLine.trim()) start = beforeStart
  return { from: start, to: end }
}

const emit = defineEmits<{
  scroll: [ratio: number]
  selection: [info: { from: number; to: number }]
  cursorLine: [line: number]
}>()

const documents = useDocumentsStore()
const settings = useSettingsStore()
const agent = useAgentStore()
const ui = useUiStore()
const workspace = useWorkspaceStore()

const host = ref<HTMLElement | null>(null)
const controller = shallowRef<EditorController | null>(null)
const dragging = ref(false)
const menu = ref<{ x: number; y: number; hasSelection: boolean; image: MenuImage | null } | null>(null)
const emojiPicker = ref<{ from: number; to: number; x: number; y: number } | null>(null)
let pendingSelection: { from: number; to: number } | null = null
// 右键按下时浏览器会先把选区收起再抛 contextmenu，这里在 capture 阶段留一份原生快照，
// 否则锁定态取不到选中文字，「复制」会变成不可点。
let pendingNativeRange: Range | null = null
let pendingNativeText = ''
let unregisterBridge: (() => void) | null = null
let autoTimer = 0
let currentLoadedId: string | null = null

/** 自动预测的最短上下文：短诗、短句也应能续写，只挡掉空文档和刚起笔的一两个字 */
const AUTO_PREDICT_MIN_CHARS = 4

const activeSnapshot = computed(() => documents.activeTab?.snapshot ?? null)
const isEmpty = computed(() => !documents.activeId || !activeSnapshot.value)

/** 文档切换时载入新状态；同一文档的外部更新只替换文本 */
/** 将活动标签及当前视图设置同步到 CodeMirror。 */
function syncEditor(): void {
  const controllerRef = controller.value
  if (!controllerRef) return
  const snapshot = activeSnapshot.value
  if (!snapshot) {
    currentLoadedId = null
    controllerRef.loadDocument('', null)
    controllerRef.setEditable(false)
    return
  }
  controllerRef.setEditable(!ui.locked)
  if (currentLoadedId !== snapshot.documentId) {
    currentLoadedId = snapshot.documentId
    controllerRef.loadDocument(snapshot.text, snapshot.documentId)
    return
  }
  if (controllerRef.getText() !== snapshot.text) {
    controllerRef.setText(snapshot.text)
  }
}

/** 在适合自动续写的编辑场景下，按设置防抖请求候选。 */
function scheduleAutoPrediction(): void {
  window.clearTimeout(autoTimer)
  if (!settings.settings.prediction.enabled || !settings.settings.prediction.auto) return
  if (agent.isRunning || !controller.value || controller.value.isComposing()) return
  if (controller.value.getText().trim().length < AUTO_PREDICT_MIN_CHARS) return
  autoTimer = window.setTimeout(() => {
    void agent.requestPrediction('auto')
  }, settings.settings.prediction.debounceMs)
}

/** 插入文稿图片，未打开文稿时可将其加入 AI 参考。 */
async function handleImageFile(file: File): Promise<void> {
  if (ui.locked) {
    ui.toast('文稿已锁定，解锁后再插入图片或附件', 'warning')
    return
  }
  try {
    const documentId = documents.activeId
    const buffer = await file.arrayBuffer()
    const name = file.name || '粘贴的图片.png'
    if (!documentId) {
      await agent.addAttachmentBytes(name, file.type, buffer)
      ui.toast('已添加为 AI 参考图片（先打开文稿才能写入本地图片）', 'info')
      return
    }
    if (!documents.activeTab?.snapshot.existsOnDisk) {
      // 未保存草稿先内嵌 base64，保存时由主进程落盘并改回相对路径。
      const dataUrl = await imageFileToDataUrl(file)
      if (documentId !== documents.activeId) return
      const alt = name.replace(/\.[^.]+$/, '').replace(/\[|\]/g, ' ')
      editorApi.current?.insertText(`\n![${alt}](${dataUrl})\n`)
      ui.toast('图片已内嵌到文稿，保存后会写成相对路径', 'info')
      return
    }
    const saved = await window.api.documents.saveImage(documentId, name, file.type, buffer)
    if (documentId !== documents.activeId) return
    const alt = saved.alt.replace(/[[\]]/g, ' ')
    editorApi.current?.insertText(`\n![${alt}](./${saved.relativePath})\n`)
    void workspace.load()
    ui.toast('图片已复制到资源目录并插入文稿', 'success')
  } catch (error) {
    ui.toast((error as Error).message || '图片处理失败', 'error')
  }
}

function onDocumentTocJump(event: Event): void {
  const offset = (event as CustomEvent<number>).detail
  if (typeof offset !== 'number') return
  ui.cursorOffset = offset
  ui.outlineJump = { from: offset }
}

function previewDocumentImage(event: MouseEvent | KeyboardEvent): void {
  const image = (event.target as HTMLElement | null)?.closest<HTMLImageElement>('.cm-widget-image img')
  if (!image) return
  event.preventDefault()
  event.stopPropagation()
  ui.openImage(image.currentSrc || image.src, image.alt || '文稿图片')
}

/** 源码模式里点悬浮缩略图：同样交给大图预览弹层 */
function onImagePreview(event: Event): void {
  const detail = (event as CustomEvent<{ src?: string; alt?: string }>).detail
  if (!detail?.src) return
  ui.openImage(detail.src, detail.alt || '文稿图片')
}

/** 记下按下右键前的原生选区，供 contextmenu 恢复 */
function rememberNativeSelection(): void {
  const selection = window.getSelection()
  const text = selection?.toString() ?? ''
  if (!selection || !selection.rangeCount || !text) {
    pendingNativeRange = null
    pendingNativeText = ''
    return
  }
  pendingNativeRange = selection.getRangeAt(0).cloneRange()
  pendingNativeText = text
}

/** 把被右键收起的原生选区放回去；节点已被重绘替换时放弃（此时仍有文字兜底） */
function restoreNativeSelection(): void {
  const range = pendingNativeRange
  const selection = window.getSelection()
  if (!range || !selection || !range.commonAncestorContainer.isConnected) return
  try {
    selection.removeAllRanges()
    selection.addRange(range)
  } catch {
    // 节点结构已变化，ignore：复制时用快照文字兜底
  }
}

/** 右键后 CodeMirror 常把选区收起，取选区时优先用按下前的快照 */
function activeRange(): { from: number; to: number } {
  const current = controller.value?.getSelection() ?? { from: 0, to: 0 }
  if (current.from !== current.to) return current
  if (pendingSelection && pendingSelection.from !== pendingSelection.to) return pendingSelection
  return current
}

/**
 * 未锁定的即时渲染下，选区覆盖渲染态表格时生成富文本复制内容：
 * HTML 带内联表格样式，纯文本仍保留 Markdown 源码。
 */
function richCopyPayload(range?: { from: number; to: number }): { html: string; text: string } | null {
  if (ui.locked || ui.mode !== 'live') return null
  const editor = controller.value
  if (!editor) return null
  const current = range ?? editor.getSelection()
  if (current.from === current.to) return null
  const doc = editor.view.state.doc
  const expanded = expandSelectionOverTables(doc, current.from, current.to)
  if (!expanded.hasTable) return null
  const markdown = doc.sliceString(expanded.from, expanded.to)
  if (!markdown.trim()) return null
  const payload = buildRichCopy(markdown, {
    documentId: documents.activeId,
    loadRemoteImages: settings.settings.editor.loadRemoteImages
  })
  return { html: payload.html, text: markdown }
}

function onEditorMouseDown(event: MouseEvent): void {
  if (event.button === 0 && (event.target as HTMLElement | null)?.closest('.cm-widget-image img')) {
    event.preventDefault()
    event.stopPropagation()
    return
  }
  // 右键：CodeMirror / 浏览器会先收起选区，先留快照再让事件继续往下走
  if (event.button === 2) {
    pendingSelection = controller.value?.getSelection() ?? null
    rememberNativeSelection()
  }
  // 锁定态把左键事件留给浏览器：可像普通网页一样拖选表格、公式与正文并复制
  if (ui.locked) {
    if (event.button === 0) event.stopPropagation()
    return
  }
}

/** 锁定态同时放行双击选词，避免 CodeMirror 接管后无法选中 */
function onEditorDblClick(event: MouseEvent): void {
  if (ui.locked) event.stopPropagation()
}

/**
 * 复制：锁定态按浏览器原生选区输出成稿文字与 HTML；
 * 未锁定态选中渲染态表格时输出带内联样式的 HTML + Markdown 文本，其余交给 CodeMirror 默认复制。
 */
function onEditorCopy(event: ClipboardEvent): void {
  if (!ui.locked) {
    const payload = richCopyPayload(controller.value?.getSelection())
    if (!payload) return
    event.preventDefault()
    event.stopPropagation()
    event.clipboardData?.setData('text/plain', payload.text)
    event.clipboardData?.setData('text/html', payload.html)
    return
  }
  const selection = window.getSelection()
  const text = selection?.toString() ?? ''
  if (!selection || !text) return
  event.preventDefault()
  // 阻断 CodeMirror 的 copy 处理器，否则它会把结果改写成源码选区
  event.stopPropagation()
  event.clipboardData?.setData('text/plain', text)
  const range = selection.rangeCount ? selection.getRangeAt(0) : null
  if (!range) return
  const holder = document.createElement('div')
  holder.append(range.cloneContents())
  inlineTableStyles(holder)
  event.clipboardData?.setData('text/html', holder.innerHTML)
}

/** 粘贴：图片走本地资源写入流程；HTML 表格转换为 Markdown 表格并按块插入，立即保持渲染样式 */
function onEditorPaste(event: ClipboardEvent): void {
  const target = event.target as HTMLElement | null
  // 表格单元格输入框、图片说明等控件自己处理粘贴
  if (target?.closest('input, textarea, .cm-widget-table')) return
  const data = event.clipboardData
  if (!data) return
  for (const item of data.items) {
    if (!item.type.startsWith('image/')) continue
    const file = item.getAsFile()
    if (!file) continue
    event.preventDefault()
    void handleImageFile(file)
    return
  }
  if (ui.locked) return
  const tableMarkdown = htmlTablesToMarkdown(data.getData('text/html'))
  if (tableMarkdown) {
    event.preventDefault()
    event.stopPropagation()
    const editor = controller.value
    if (!editor) return
    if (ui.mode === 'live') editor.insertMarkdownBlock(tableMarkdown)
    else editor.insertText(tableMarkdown)
    return
  }
  const text = data.getData('text/plain')
  if (ui.mode === 'live' && text && isMarkdownTableSource(text)) {
    event.preventDefault()
    event.stopPropagation()
    controller.value?.insertMarkdownBlock(text.trim())
  }
}

/**
 * 读取右键落点上的图片 Widget。
 * Widget 在渲染时把源码区间写进 data 属性，这里只做读取与校验，不再回查文档。
 */
function imageAt(target: EventTarget | null): MenuImage | null {
  const element = (target as HTMLElement | null)?.closest<HTMLElement>('.cm-widget-image')
  if (!element) return null
  const from = Number(element.dataset.imageFrom)
  const to = Number(element.dataset.imageTo)
  if (!Number.isFinite(from) || !Number.isFinite(to) || to <= from) return null
  const img = element.querySelector('img')
  return {
    src: img?.currentSrc || img?.src || '',
    from,
    to,
    block: element.dataset.imageBlock === '1'
  }
}

function onContextMenu(event: MouseEvent): void {
  const editor = controller.value
  if (!editor || !host.value) return
  event.preventDefault()
  // 图片有自己的复制/剪切语义，不再按文字选区判断可用性
  const image = imageAt(event.target)
  const rect = host.value.getBoundingClientRect()
  const menuHeight = image ? 96 : 300
  const x = Math.max(6, Math.min(event.clientX - rect.left, rect.width - 200))
  const y = Math.max(6, Math.min(event.clientY - rect.top, rect.height - menuHeight))
  if (image) {
    menu.value = { x, y, hasSelection: false, image }
    return
  }
  let hasSelection: boolean
  if (ui.locked) {
    // 锁定态用原生选区：被右键收起过就先还原，还原失败时用快照文字判定
    if (!window.getSelection()?.toString() && pendingNativeText) restoreNativeSelection()
    const selectedText = window.getSelection()?.toString() ?? ''
    hasSelection = selectedText.length > 0 || pendingNativeText.length > 0
  } else {
    const selection = activeRange()
    // 右键可能让光标先收起：恢复按下右键前的选区，保证样式作用在原文字上
    if (selection.from !== selection.to) editor.setSelection(selection.from, selection.to)
    hasSelection = selection.from !== selection.to
  }
  menu.value = { x, y, hasSelection, image: null }
}

function closeMenu(): void {
  menu.value = null
}

/** 关闭编辑区浮层：右键菜单与表情面板 */
function closeOverlays(): void {
  menu.value = null
  emojiPicker.value = null
}

function onMenuKeydown(event: KeyboardEvent): void {
  if (event.key === 'Escape') closeOverlays()
}

/** 计算表情面板相对编辑区的位置；锚点不在可视区时返回 null */
function emojiPosition(range: { from: number; to: number }): { x: number; y: number } | null {
  const view = controller.value?.view
  const hostEl = host.value
  if (!view || !hostEl) return null
  const position = Math.max(0, Math.min(range.from, view.state.doc.length))
  const coords = view.coordsAtPos(position)
  if (!coords) return null
  // 锚点滚出可视区就不再跟随，直接收起面板
  const scroller = view.scrollDOM.getBoundingClientRect()
  if (coords.bottom < scroller.top || coords.top > scroller.bottom) return null
  const rect = hostEl.getBoundingClientRect()
  const width = 306
  const height = 300
  let x = coords.left - rect.left
  let y = coords.bottom - rect.top + 8
  if (x + width > rect.width - 8) x = Math.max(8, rect.width - width - 8)
  if (y + height > rect.height - 8) y = Math.max(8, coords.top - rect.top - height - 8)
  return { x, y }
}

/** 表情简码插入后在光标下方弹出选择器，必要时上移或左移，避免超出编辑区 */
function openEmojiPicker(range: { from: number; to: number }): void {
  const position = emojiPosition(range) ?? { x: 24, y: 24 }
  emojiPicker.value = { ...range, ...position }
}

/** 滚动时让面板跟着表情走，表情滚出可视区则关闭 */
function repositionEmojiPicker(): void {
  const picker = emojiPicker.value
  if (!picker) return
  const position = emojiPosition(picker)
  if (!position) {
    emojiPicker.value = null
    return
  }
  if (position.x !== picker.x || position.y !== picker.y) {
    emojiPicker.value = { ...picker, ...position }
  }
}

/** 编辑区滚动：右键菜单直接收起，表情面板跟随锚点 */
function onEditorScroll(): void {
  menu.value = null
  repositionEmojiPicker()
}

function closeEmojiPicker(): void {
  emojiPicker.value = null
}

/** 点击表情面板以外的区域时收起，避免面板遮住正文 */
function onDocumentPointerDown(event: PointerEvent): void {
  if (!emojiPicker.value) return
  const target = event.target as HTMLElement | null
  if (target?.closest('.emoji-picker')) return
  closeEmojiPicker()
}

/** 用选中的简码替换刚插入的表情，光标停在后面可继续输入 */
function pickEmoji(name: string): void {
  const picker = emojiPicker.value
  if (!picker) return
  emojiPicker.value = null
  controller.value?.replaceRange(picker.from, picker.to, `:${name}:`)
}

/** 锁定态全选渲染后的正文，供直接复制（包含表格、公式与图片说明） */
function selectRenderedContent(): void {
  const content = host.value?.querySelector('.cm-content')
  const selection = window.getSelection()
  if (!content || !selection) return
  const range = document.createRange()
  range.selectNodeContents(content)
  selection.removeAllRanges()
  selection.addRange(range)
}

async function runMenuAction(action: ContextAction): Promise<void> {
  const editor = controller.value
  const image = menu.value?.image ?? null
  menu.value = null
  if (!editor) return
  switch (action) {
    case 'bold':
    case 'italic':
    case 'mark':
    case 'underline':
    case 'strike':
    case 'code':
      editor.wrapSelection(action)
      break
    case 'link':
      editor.wrapLink()
      break
    case 'clear':
      editor.clearInlineFormat()
      break
    case 'selectAll':
      if (ui.locked) {
        selectRenderedContent()
        break
      }
      editor.selectAll()
      editor.focus()
      break
    case 'copy': {
      // 锁定态取浏览器原生选区，复制到的就是屏幕上看到的成稿文字
      if (ui.locked) {
        const selection = window.getSelection()
        const text = selection?.toString() || pendingNativeText
        if (!text) break
        const nativeRange =
          selection?.rangeCount && selection.toString()
            ? selection.getRangeAt(0)
            : pendingNativeRange && pendingNativeRange.commonAncestorContainer.isConnected
              ? pendingNativeRange
              : null
        if (nativeRange) {
          const holder = document.createElement('div')
          holder.append(nativeRange.cloneContents())
          inlineTableStyles(holder)
          await window.api.app
            .writeClipboardRich(holder.innerHTML, text)
            .catch(() => window.api.app.writeClipboardText(text).catch(() => undefined))
        } else {
          await window.api.app.writeClipboardText(text).catch(() => undefined)
        }
        break
      }
      const range = activeRange()
      const payload = richCopyPayload(range)
      if (payload) {
        await window.api.app
          .writeClipboardRich(payload.html, payload.text)
          .catch(() => window.api.app.writeClipboardText(payload.text).catch(() => undefined))
        break
      }
      const text = editor.getText().slice(range.from, range.to)
      if (text) await window.api.app.writeClipboardText(text).catch(() => undefined)
      break
    }
    case 'cut': {
      const range = activeRange()
      const text = editor.getText().slice(range.from, range.to)
      if (text) {
        await window.api.app.writeClipboardText(text).catch(() => undefined)
        editor.applyEdits([{ from: range.from, to: range.to, insert: '' }])
      }
      break
    }
    case 'paste': {
      const text = await window.api.app.readClipboardText().catch(() => '')
      if (!text) break
      if (ui.mode === 'live' && isMarkdownTableSource(text)) editor.insertMarkdownBlock(text.trim())
      else editor.insertText(text)
      break
    }
    case 'copyImage': {
      if (image) await copyImageToClipboard(image.src)
      break
    }
    case 'cutImage': {
      if (!image) break
      // 先写剪贴板再删源码：复制失败时保留图片，避免两边都落空；
      // 图片本身已失效（没有地址）时只做删除
      if (image.src && !(await copyImageToClipboard(image.src))) break
      const text = editor.getText()
      const range = image.block
        ? blockImageCutRange(text, image.from, image.to)
        : { from: image.from, to: image.to }
      editor.applyEdits([{ ...range, insert: '' }])
      break
    }
  }
}

onMounted(() => {
  if (!host.value) return
  const instance = new EditorController(
    host.value,
    {
      documentId: activeSnapshot.value?.documentId ?? null,
      mode: ui.mode,
      dark: settings.isDark,
      loadRemoteImages: settings.settings.editor.loadRemoteImages,
      lineNumbers: settings.settings.editor.showLineNumbers,
      typewriter: settings.settings.editor.typewriter,
      spellcheck: false,
      locked: ui.locked
    },
    {
      onTextChange: (text) => {
        closeEmojiPicker()
        documents.onEditorText(text)
        scheduleAutoPrediction()
      },
      onSelection: (selection, lineNumber, _lineText, docChanged) => {
        emit('selection', selection)
        emit('cursorLine', lineNumber)
        if (!docChanged && editorApi.current?.hasGhost()) editorApi.current.clearGhost()
        if (!docChanged) window.clearTimeout(autoTimer)
      },
      onScroll: (ratio) => emit('scroll', ratio),
      onEmojiInserted: (range) => openEmojiPicker(range)
    }
  )
  controller.value = instance
  editorApi.current = instance
  syncEditor()

  instance.view.scrollDOM.addEventListener('scroll', onEditorScroll, { passive: true })
  // CodeMirror 会拦截冒泡阶段的右键事件，这里用捕获阶段先拿到选区与坐标
  host.value?.addEventListener('mousedown', onEditorMouseDown, true)
  host.value?.addEventListener('dblclick', onEditorDblClick, true)
  host.value?.addEventListener('copy', onEditorCopy, true)
  host.value?.addEventListener('contextmenu', onContextMenu, true)
  document.addEventListener('pointerdown', onDocumentPointerDown, true)
  document.addEventListener('pointerdown', closeOverlays)
  document.addEventListener('keydown', onMenuKeydown)

  // 图片与表格粘贴：捕获阶段先拦下，避免 CodeMirror 先插入源码文本
  instance.view.dom.addEventListener('paste', onEditorPaste, true)

  unregisterBridge = window.api.bridge.onRequest((request) => {
    if (request.type === 'sync') {
      return {
        requestId: request.requestId,
        ok: true,
        text: documents.currentTextFor(request.documentId),
        revision: documents.tabs.find((tab) => tab.snapshot.documentId === request.documentId)?.snapshot
          .revision
      }
    }
    if (request.type === 'reveal') {
      if (documents.activeId === request.documentId) {
        controller.value?.revealOffset(request.from)
      }
      return { requestId: request.requestId, ok: true }
    }
    const text = documents.applyRemoteEdits(request.documentId, request.edits, request.reveal)
    if (text === null) {
      return {
        requestId: request.requestId,
        ok: false,
        error: { code: 'FILE_NOT_FOUND', message: '目标文档未在编辑器中打开。' }
      }
    }
    return { requestId: request.requestId, ok: true, text, revision: request.expectedRevision + 1 }
  })
})

onBeforeUnmount(() => {
  window.clearTimeout(autoTimer)
  controller.value?.view.dom.removeEventListener('paste', onEditorPaste, true)
  host.value?.removeEventListener('mousedown', onEditorMouseDown, true)
  host.value?.removeEventListener('dblclick', onEditorDblClick, true)
  host.value?.removeEventListener('copy', onEditorCopy, true)
  host.value?.removeEventListener('contextmenu', onContextMenu, true)
  document.removeEventListener('pointerdown', onDocumentPointerDown, true)
  document.removeEventListener('pointerdown', closeMenu)
  document.removeEventListener('keydown', onMenuKeydown)
  unregisterBridge?.()
  editorApi.current = null
  controller.value?.destroy()
})

watch(
  () => documents.activeId,
  () => {
    closeOverlays()
    syncEditor()
  }
)
watch(
  () => activeSnapshot.value?.revision,
  () => {
    const controllerRef = controller.value
    const snapshot = activeSnapshot.value
    if (!controllerRef || !snapshot) return
    if (currentLoadedId !== snapshot.documentId) return
    // 输入法组合期间整体替换正文会打断上屏、让光标跳位，等组合结束再同步
    if (controllerRef.isComposing()) return
    if (controllerRef.getText() !== snapshot.text) controllerRef.setText(snapshot.text)
  }
)

watch(
  () => ui.mode,
  (mode) => controller.value?.setMode(mode)
)
watch(
  () => ui.locked,
  (locked) => {
    const controllerRef = controller.value
    if (!controllerRef) return
    if (locked) closeOverlays()
    controllerRef.setLocked(locked)
    // 没有打开的文稿时保持不可编辑，避免解锁后写入无主缓冲区
    if (!documents.activeId) controllerRef.setEditable(false)
  }
)
watch(
  () => settings.isDark,
  (dark) => controller.value?.setDark(dark)
)
watch(
  () => settings.settings.editor.loadRemoteImages,
  (value) => controller.value?.setLoadRemoteImages(value)
)
watch(
  () => settings.settings.editor.showLineNumbers,
  (value) => controller.value?.setLineNumbers(value)
)
watch(
  () => settings.settings.editor.typewriter,
  (value) => controller.value?.setTypewriter(value)
)

/** 生效中的正文排版：字体、字号、行距与版心宽度的组合，变化时需要让编辑器重测 */
const articleLayoutKey = computed(() => {
  const article = resolveArticleTypography(settings.settings.typography)
  return [article.font, article.fontSize, article.lineHeight, article.width].join('|')
})

// 宽度档位与正文排版只改 CSS，不改变滚动容器尺寸，
// CodeMirror 不会自动重测；通知编辑器重排，选区和光标才能跟随文字
watch([() => ui.contentWidth, articleLayoutKey], () => controller.value?.refreshLayout())

function onDragOver(event: DragEvent): void {
  if (
    event.dataTransfer?.types.includes('Files') &&
    !Array.from(event.dataTransfer.items).some((item) => item.type.startsWith('image/'))
  )
    return
  event.preventDefault()
  dragging.value = true
}

function onDrop(event: DragEvent): void {
  dragging.value = false
  const files = event.dataTransfer?.files
  if (files?.length) {
    event.preventDefault()
    for (const file of Array.from(files)) {
      if (!file.type.startsWith('image/')) continue
      void handleImageFile(file)
      break
    }
    return
  }
  const id = event.dataTransfer?.getData('text/plain')
  if (!id) return
  event.preventDefault()
  if (ui.locked) {
    ui.toast('文稿已锁定，解锁后再插入内容', 'warning')
    return
  }
  if (id === 'image') {
    void insertImageElement()
    return
  }
  controller.value?.insertSnippet(id)
}

/** 供父组件把键盘焦点交还给当前编辑视图。 */
defineExpose({ focus: () => controller.value?.focus() })
</script>

<template>
  <div
    ref="host"
    class="editor-host"
    :class="{ 'drag-over': dragging, empty: isEmpty }"
    @moye-outline-jump="onDocumentTocJump"
    @moye-image-preview="onImagePreview"
    @click.capture="previewDocumentImage"
    @keydown.enter.capture="previewDocumentImage"
    @dragover="onDragOver"
    @dragleave="dragging = false"
    @drop="onDrop"
  >
    <div v-if="isEmpty" class="editor-empty">
      <div class="welcome">
        <h1 class="welcome-title">让想法，自然成文</h1>
        <p class="welcome-subtitle">一个安静的空间，装下你所有的灵感。</p>
        <button type="button" class="welcome-start" @click="documents.newUntitled()">从一段文字开始</button>
      </div>
    </div>
    <SelectionMenu
      v-if="menu"
      :x="menu.x"
      :y="menu.y"
      :has-selection="menu.hasSelection"
      :locked="ui.locked"
      :image="Boolean(menu.image)"
      @action="runMenuAction"
      @close="closeMenu"
    />
    <EmojiPicker
      v-if="emojiPicker"
      :x="emojiPicker.x"
      :y="emojiPicker.y"
      @pick="pickEmoji"
      @close="closeEmojiPicker"
    />
  </div>
</template>

<style scoped>
.editor-host {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  position: relative;
  background: var(--page);
}

.editor-host :deep(.cm-editor) {
  flex: 1;
  min-height: 0;
}

/* 无标签时旧编辑器仍挂载着，先藏起来，避免底层占位文字透出来 */
.editor-host.empty :deep(.cm-editor) {
  visibility: hidden;
}

.editor-empty {
  position: absolute;
  inset: 0;
  z-index: 2;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 32px 48px;
  background:
    radial-gradient(58% 46% at 78% 16%, color-mix(in srgb, var(--accent) 5%, transparent), transparent 72%),
    radial-gradient(46% 38% at 12% 84%, color-mix(in srgb, var(--accent) 4%, transparent), transparent 74%),
    var(--page);
}

/* 欢迎语整体在内容区水平、垂直居中 */
.welcome {
  width: min(680px, 100%);
  text-align: center;
}

.welcome-title {
  margin: 0;
  color: var(--text);
  font-family: 'Songti SC', 'Source Han Serif SC', 'Noto Serif CJK SC', SimSun, serif;
  font-size: clamp(34px, 3.4vw, 46px);
  font-weight: 400;
  line-height: 1.45;
  letter-spacing: 0.16em;
  white-space: nowrap;
}

.welcome-subtitle {
  margin: 20px 0 0;
  color: var(--muted);
  font-size: 13px;
  line-height: 1.9;
  letter-spacing: 0.12em;
}

.welcome-start {
  display: inline-flex;
  align-items: center;
  gap: 10px;
  margin-top: 34px;
  padding: 0 0 7px;
  border: 0;
  border-bottom: 1px solid color-mix(in srgb, var(--accent) 45%, transparent);
  border-radius: 0;
  background: none;
  color: var(--accent);
  font-family: inherit;
  font-size: 13px;
  letter-spacing: 0.16em;
  cursor: pointer;
  transition:
    color 0.18s ease,
    border-color 0.18s ease;
}

.welcome-start::after {
  content: '→';
  font-family: var(--ui-font);
  font-size: 15px;
  line-height: 1;
  letter-spacing: 0;
  transition: transform 0.18s ease;
}

.welcome-start:hover {
  color: var(--accent-strong);
  border-bottom-color: var(--accent-strong);
}

.welcome-start:hover::after {
  transform: translateX(4px);
}
</style>
