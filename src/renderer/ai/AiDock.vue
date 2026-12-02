<script setup lang="ts">
/**
 * AI 面板：任务进度、澄清、审阅入口、附件与参考材料、模型选择与预测触发。
 * 面板占据布局空间，不覆盖正文。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import type { AgentApprovalMode, AgentTaskScope, ReferenceRole } from '@shared/types'
import { resolveAgentScope } from '@shared/agentScope'
import { useAgentStore } from '../stores/agent'
import { useDocumentsStore } from '../stores/documents'
import { useSettingsStore } from '../stores/settings'
import { useUiStore } from '../stores/ui'
import { useWorkspaceStore } from '../stores/workspace'
import { editorApi } from '../lib/editorApi'
import Icon from '../components/Icon.vue'
import PickerSelect from '../components/PickerSelect.vue'
import type { PickerOption } from '../components/picker'
import AttachmentPreview from './AttachmentPreview.vue'

const agent = useAgentStore()
const documents = useDocumentsStore()
const settings = useSettingsStore()
const ui = useUiStore()
const workspace = useWorkspaceStore()

const updatingApproval = ref(false)
const approvalOpen = ref(false)
const approvalTrigger = ref<HTMLButtonElement | null>(null)
const approvalMenu = ref<HTMLElement | null>(null)
const providerOpen = ref(false)
const providerTrigger = ref<HTMLButtonElement | null>(null)
const providerMenu = ref<HTMLElement | null>(null)
const approvalMode = computed(() => settings.settings.agent.approvalMode)
const webEnabled = computed(() => settings.settings.web.enabled)
const automaticScope = computed(() => resolveAgentScope('auto', approvalMode.value, Boolean(workspace.info)))
const approvalOptions: Record<AgentApprovalMode, { label: string; description: string; icon: string }> = {
  ask: { label: '请求批准', description: '每次修改都需你批准', icon: 'lock' },
  assisted: { label: '帮我批准', description: '可处理工作区任务，重要或大幅修改需你批准', icon: 'shield' },
  full_access: { label: '完全访问', description: '自动应用通过校验的工作区修改', icon: 'unlock' }
}

async function toggleApproval(): Promise<void> {
  if (!settings.loaded || updatingApproval.value) return
  if (approvalOpen.value) {
    approvalOpen.value = false
    return
  }
  closePopups()
  approvalOpen.value = true
  await nextTick()
  approvalMenu.value?.querySelector<HTMLElement>('[aria-checked="true"]')?.focus()
}

function onMenuKeydown(event: KeyboardEvent, close: () => void): void {
  if (event.key === 'Escape') {
    event.preventDefault()
    event.stopPropagation()
    close()
    return
  }
  if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return
  event.preventDefault()
  const items = Array.from((event.currentTarget as HTMLElement).querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]'))
  const index = items.indexOf(document.activeElement as HTMLButtonElement)
  const next = event.key === 'Home' ? 0 : event.key === 'End' ? items.length - 1
    : (index + (event.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length
  items[next]?.focus()
}

function closeApprovalMenu(): void {
  approvalOpen.value = false
  approvalTrigger.value?.focus()
}

async function toggleProvider(): Promise<void> {
  if (!agent.providers.length) return
  if (providerOpen.value) {
    closeProviderMenu()
    return
  }
  closePopups()
  providerOpen.value = true
  await nextTick()
  const menu = providerMenu.value
  const option = menu?.querySelector<HTMLElement>('[aria-checked="true"]')
    ?? menu?.querySelector<HTMLElement>('[role="menuitemradio"]')
  option?.focus()
}

function closeProviderMenu(): void {
  providerOpen.value = false
  providerTrigger.value?.focus()
}

/** 从模型菜单直接跳到「模型服务」设置页 */
function openProviderSettings(): void {
  providerOpen.value = false
  ui.modal = 'providers'
}

function changeProvider(providerId: string): void {
  agent.setProvider(providerId)
  closeProviderMenu()
}

function onProviderFocusOut(event: FocusEvent): void {
  if ((event.currentTarget as HTMLElement).contains(event.relatedTarget as Node | null)) return
  providerOpen.value = false
}

function onApprovalFocusOut(event: FocusEvent): void {
  if ((event.currentTarget as HTMLElement).contains(event.relatedTarget as Node | null)) return
  approvalOpen.value = false
}

async function changeApproval(mode: AgentApprovalMode): Promise<void> {
  approvalOpen.value = false
  approvalTrigger.value?.focus()
  if (mode === approvalMode.value) return
  updatingApproval.value = true
  try {
    await settings.update({ agent: { approvalMode: mode } })
  } catch (error) {
    ui.toast((error as Error).message || '审批模式保存失败', 'error')
  } finally {
    updatingApproval.value = false
  }
}

const attachOpen = ref(false)
const urlOpen = ref(false)
const urlValue = ref('')
const answerText = ref('')
const scrollArea = ref<HTMLElement | null>(null)
const selectedHistory = ref<string[]>([])
const clearingHistory = ref(false)
const olderTurns = computed(() => agent.history.filter((entry) => entry.task.taskId !== agent.task.taskId).reverse())
const canDeleteHistory = computed(() => !agent.historyLoading && agent.history.some(
  (entry) => entry.task.taskId !== agent.task.taskId || !running.value
))

async function removeHistory(ids: string[] | null): Promise<void> {
  await agent.deleteHistory(ids)
  selectedHistory.value = []
  clearingHistory.value = false
}

async function loadOlder(): Promise<void> {
  const element = scrollArea.value
  if (!element) return
  const height = element.scrollHeight
  const top = element.scrollTop
  await agent.loadHistory(true)
  await nextTick()
  if (scrollArea.value === element) element.scrollTop = top + element.scrollHeight - height
}

const hasSelection = computed(() => ui.selectionFrom !== ui.selectionTo)
/** 选区字数，用于提示本次会附带多少内容给模型 */
const selectionLength = computed(() => Math.max(0, ui.selectionTo - ui.selectionFrom))
/** "选中部分"作用域下选区是改写目标，不再重复作为上下文 */
const showSelectionChip = computed(() => hasSelection.value && agent.scope !== 'selection')
const contextTitle = computed(() => documents.activeTab?.snapshot.title ?? '工作区')
const hasTask = computed(() => agent.task.status !== 'idle')
const running = computed(() => agent.task.status === 'running' || agent.task.status === 'waiting_input')
const providerReady = computed(() => Boolean(agent.selectedProvider))

/** AI 作用范围：与「切换模型」同款弹层，副标题说明每种范围会用到什么 */
const scopeOptions = computed<Array<PickerOption<AgentTaskScope | 'auto'>>>(() => [
  {
    value: 'auto',
    label: automaticScope.value === 'workspace' ? '工作区（自动）' : '仅此文档（自动）',
    description: '按当前任务自动选择上下文范围',
    icon: 'wand'
  },
  {
    value: 'document',
    label: '仅此文档',
    description: '只使用当前打开的文稿',
    icon: 'file'
  },
  {
    value: 'selection',
    label: '选中部分',
    description: hasSelection.value ? '只处理选中的文字' : '先在正文中选中一段文字',
    icon: 'text-cursor',
    disabled: !hasSelection.value,
    disabledHint: '当前没有选中文字'
  },
  {
    value: 'workspace',
    label: '工作区',
    description: workspace.info ? '检索当前工作目录中的文稿' : '需要先打开一个工作目录',
    icon: 'folder',
    disabled: !workspace.info,
    disabledHint: '尚未打开工作目录'
  }
])

const roleOptions: Array<{ value: ReferenceRole; label: string; icon: string }> = [
  { value: 'facts', label: '事实依据', icon: 'file' },
  { value: 'data', label: '待提取数据', icon: 'table' },
  { value: 'writing_style', label: '写作风格', icon: 'sparkles' },
  { value: 'visual_style', label: '视觉样式', icon: 'image' }
]

/** 当前展开用途菜单的参考来源 */
const roleMenuId = ref<string | null>(null)

function roleLabel(value: ReferenceRole): string {
  return roleOptions.find((item) => item.value === value)?.label ?? '参考用途'
}

function toggleRoleMenu(sourceId: string): void {
  roleMenuId.value = roleMenuId.value === sourceId ? null : sourceId
}

function onRoleFocusOut(event: FocusEvent): void {
  if ((event.currentTarget as HTMLElement).contains(event.relatedTarget as Node | null)) return
  roleMenuId.value = null
}

/** 附件缩略图：按需读取 data URL，点击可放大预览 */
const thumbnails = ref<Record<string, string>>({})

async function loadThumbnails(): Promise<void> {
  for (const item of agent.selectedAttachments.slice(0, 8)) {
    if (thumbnails.value[item.attachmentId]) continue
    const url = await window.api.attachments.dataUrl(item.attachmentId).catch(() => null)
    if (url) thumbnails.value = { ...thumbnails.value, [item.attachmentId]: url }
  }
}

function previewAttachment(item: { attachmentId: string; name: string; mime: string; size: number }): void {
  const src = thumbnails.value[item.attachmentId]
  if (!src) return
  const size =
    item.size > 1024 * 1024
      ? `${(item.size / 1024 / 1024).toFixed(1)} MB`
      : `${Math.round(item.size / 1024)} KB`
  ui.openImage(src, item.name, `${item.mime} · ${size}`)
}

watch(
  () => agent.selectedAttachments.map((item) => item.attachmentId).join(','),
  () => void loadThumbnails(),
  { immediate: true }
)

function toggleAttach(): void {
  const next = !attachOpen.value
  closePopups()
  attachOpen.value = next
}

/* ------------------------- 拖入与粘贴文件 ------------------------- */

const dropActive = ref(false)
let dragDepth = 0

function hasFiles(event: DragEvent): boolean {
  return Boolean(event.dataTransfer?.types.includes('Files'))
}

function onDragEnter(event: DragEvent): void {
  if (!hasFiles(event)) return
  event.preventDefault()
  event.stopPropagation()
  dragDepth += 1
  dropActive.value = true
}

function onDragOver(event: DragEvent): void {
  if (!hasFiles(event)) return
  event.preventDefault()
  event.stopPropagation()
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy'
}

function onDragLeave(event: DragEvent): void {
  if (!hasFiles(event)) return
  // 拖出窗口时 relatedTarget 为空，直接收起提示
  if (!event.relatedTarget) {
    dragDepth = 0
    dropActive.value = false
    return
  }
  dragDepth = Math.max(0, dragDepth - 1)
  if (dragDepth === 0) dropActive.value = false
}

/** 图片作为视觉附件，文档作为参考材料；单个文件失败不影响其余文件 */
async function ingestFiles(files: File[]): Promise<void> {
  const key = agent.currentKey
  if (files.length > 6) ui.toast('一次最多添加 6 个文件，已处理前 6 个。', 'warning')
  for (const file of files.slice(0, 6)) {
    try {
      if (file.size > 15 * 1024 * 1024) throw new Error('文件超过 15MB 限制。')
      const buffer = await file.arrayBuffer()
      if (/^image\/(png|jpeg|gif|webp)$/.test(file.type) || /\.(png|jpe?g|gif|webp)$/i.test(file.name)) {
        await agent.addAttachmentBytes(file.name || '粘贴的图片.png', file.type, buffer, key)
        ui.toast('附件上传成功：' + (file.name || '粘贴的图片.png'), 'success')
      } else {
        const source = await agent.addReferenceBytes(file.name || '参考文件', buffer, key)
        ui.toast('附件上传成功：' + source.title, 'success')
        if (source.status === 'partial' && source.message) ui.toast(file.name + '：' + source.message, 'warning', 5000)
      }
    } catch (error) {
      ui.toast(`${file.name || '文件'} 添加失败：${(error as Error).message}`, 'error', 4200)
    }
  }
}

function onPaste(event: ClipboardEvent): void {
  const files = [...(event.clipboardData?.files ?? [])]
  if (!files.length) return
  event.preventDefault()
  void ingestFiles(files)
}

async function onDrop(event: DragEvent): Promise<void> {
  dragDepth = 0
  dropActive.value = false
  const files = [...(event.dataTransfer?.files ?? [])]
  if (!files.length) return
  event.preventDefault()
  event.stopPropagation()
  await ingestFiles(files)
}

async function pickImages(): Promise<void> {
  attachOpen.value = false
  try {
    await agent.addAttachmentDialog()
  } catch (error) {
    ui.toast((error as Error).message || '添加图片失败', 'error')
  }
}

async function pickFile(): Promise<void> {
  attachOpen.value = false
  try {
    await agent.addReferenceFile()
  } catch (error) {
    ui.toast((error as Error).message || '添加参考文件失败', 'error')
  }
}

function openUrlInput(): void {
  attachOpen.value = false
  urlOpen.value = true
  urlValue.value = ''
}

async function confirmUrl(): Promise<void> {
  const value = urlValue.value.trim()
  if (!value) return
  try {
    await agent.addReferenceWeb(value)
    urlOpen.value = false
    ui.toast('已读取网页正文并加入参考', 'success')
  } catch (error) {
    ui.toast((error as Error).message || '读取网页失败', 'error')
  }
}

async function addCurrentDocument(): Promise<void> {
  attachOpen.value = false
  try {
    await agent.addReferenceDocument()
  } catch (error) {
    ui.toast((error as Error).message || '添加当前文档失败', 'error')
  }
}

async function changeRole(sourceId: string, role: ReferenceRole): Promise<void> {
  roleMenuId.value = null
  try {
    await agent.setSourceRoles(sourceId, [role])
  } catch (error) {
    ui.toast((error as Error).message || '更新用途失败', 'error')
  }
}

function send(): void {
  if (running.value) {
    void agent.cancel()
    return
  }
  if (updatingApproval.value) return
  if (!agent.prompt.trim()) {
    ui.toast('先写下一点想法，或选择一个快捷指令', 'warning')
    return
  }
  if (!providerReady.value) {
    ui.toast('请先添加模型服务', 'warning')
    ui.modal = 'providers'
    return
  }
  void agent.start()
}

function onKeydown(event: KeyboardEvent): void {
  if (event.isComposing) return
  if (event.key === 'Enter' && !event.shiftKey) {
    event.preventDefault()
    send()
  }
}

function usePrompt(text: string): void {
  agent.prompt = text
}

async function submitAnswer(option?: string): Promise<void> {
  const value = (option ?? answerText.value).trim()
  if (!value) return
  await agent.answer(value, option)
  answerText.value = ''
}

function openReview(): void {
  if (!agent.task.proposalId) return
  void agent.openReview(agent.task.proposalId)
}

async function rejectProposal(): Promise<void> {
  if (!agent.task.proposalId) return
  await agent.rejectProposal(agent.task.proposalId)
}

function undoApplied(): void {
  const ok = editorApi.current?.undo() ?? false
  ui.toast(ok ? '已撤销本次编辑' : '没有可撤销的编辑', ok ? 'success' : 'info')
}

function restoreApplied(): void {
  const transactionId = agent.task.applied?.transactionId
  if (!transactionId) return
  void agent.restoreTransaction(transactionId)
}

function retry(): void {
  if (!agent.task.prompt) return
  agent.prompt = agent.task.prompt
  void agent.start()
}

function predict(): void {
  void agent.requestPrediction('manual')
}

async function removePreviewSource(): Promise<void> {
  const source = agent.previewSource
  if (!source) return
  await agent.removeSource(source.sourceId)
  agent.closeSourcePreview()
}

function closePopups(): void {
  providerOpen.value = false
  approvalOpen.value = false
  attachOpen.value = false
  urlOpen.value = false
}

onMounted(() => document.addEventListener('click', closePopups))
onBeforeUnmount(() => document.removeEventListener('click', closePopups))

watch(
  () => [agent.task.text, agent.task.tools.length, agent.task.clarification, agent.task.status],
  async () => {
    const element = scrollArea.value
    if (element && element.scrollHeight - element.clientHeight - element.scrollTop > 70) return
    await nextTick()
    if (scrollArea.value) scrollArea.value.scrollTop = scrollArea.value.scrollHeight
  }
)
watch(() => agent.currentKey, () => {
  answerText.value = ''
  selectedHistory.value = []
  clearingHistory.value = false
})
watch(() => agent.history[0]?.task.taskId, async () => {
  await nextTick()
  if (scrollArea.value) scrollArea.value.scrollTop = scrollArea.value.scrollHeight
})
</script>

<template>
  <div class="ai-dock" :class="{ collapsed: ui.aiCollapsed }">
    <div class="ai-grab">
      <button
        :aria-label="ui.aiCollapsed ? '展开 AI 助手' : '收起 AI 助手'"
        :title="ui.aiCollapsed ? '展开 AI 助手' : '收起 AI 助手'"
        @click="ui.toggleAi()"
      >
        <Icon :name="ui.aiCollapsed ? 'chevron-up' : 'chevron-down'" :size="12" />
      </button>
    </div>

    <div class="ai-collapsed">
      <button @click="ui.setAiCollapsed(false)">
        <Icon name="sparkles" :size="14" />
        AI 写作助手
        <span class="muted">改写、整理，让想法更清晰</span>
        <Icon name="chevron-up" :size="13" />
      </button>
    </div>

    <div
      class="ai-expanded"
      :class="{ 'drop-active': dropActive }"
      @paste="onPaste"
      @dragenter="onDragEnter"
      @dragover="onDragOver"
      @dragleave="onDragLeave"
      @drop="onDrop"
    >
      <div v-if="dropActive" class="drop-hint"><Icon name="upload" :size="16" />松开以添加图片或参考文件</div>
      <div class="ai-topline">
        <span class="ai-label"><Icon name="sparkles" :size="14" />写作助手</span>
        <span class="context-chip">
          <Icon name="file" :size="11" />
          <span class="context-title">{{ contextTitle }}</span>
          <PickerSelect
            id="agent-scope"
            v-model="agent.scope"
            variant="inline"
            placement="top"
            align="end"
            heading="AI 作用范围"
            aria-label="AI 作用范围"
            :options="scopeOptions"
          />
        </span>
        <span class="ai-privacy"><Icon name="shield" :size="11" />内容由你掌控</span>
      </div>

      <div v-if="canDeleteHistory || clearingHistory" class="history-actions">
        <button class="textbtn" :disabled="!selectedHistory.length" @click="removeHistory(selectedHistory)">
          删除所选{{ selectedHistory.length ? '（' + selectedHistory.length + '）' : '' }}
        </button>
        <button v-if="!clearingHistory" class="textbtn" @click="clearingHistory = true">清空对话</button>
        <template v-else>
          <button class="textbtn" @click="removeHistory(null)">确认清空</button>
          <button class="textbtn" @click="clearingHistory = false">取消</button>
        </template>
      </div>
      <div v-if="hasTask || agent.history.length || agent.historyLoading" ref="scrollArea" class="ai-scroll">
        <button v-if="agent.historyHasMore" class="textbtn" :disabled="agent.historyLoading" @click="loadOlder">
          加载更早的对话
        </button>
        <article v-for="entry in olderTurns" :key="entry.task.taskId" class="task-panel history-turn">
          <div class="task-head">
            <label><input v-model="selectedHistory" type="checkbox" :value="entry.task.taskId" />选择此轮</label>
            <time class="time">{{ new Date(entry.task.createdAt).toLocaleString() }}</time>
            <button class="textbtn" @click="removeHistory([entry.task.taskId])">删除</button>
          </div>
          <p class="conversation-prompt">{{ entry.task.prompt }}</p>
          <div v-if="entry.text" class="task-text">{{ entry.text }}</div>
          <div v-if="entry.error" class="task-error">{{ entry.error.message }}</div>
          <button v-if="entry.task.status === 'reviewing' && entry.proposalId" class="textbtn"
            @click="agent.openReview(entry.proposalId)">查看差异</button>
          <details v-if="entry.stepsText || entry.toolLog.length" class="task-process">
            <summary>执行过程</summary>
            <p v-if="entry.stepsText" class="task-text">{{ entry.stepsText }}</p>
            <div v-for="tool in entry.toolLog" :key="tool.callId" class="history-step">
              {{ tool.title }} · {{ tool.summary }}
            </div>
          </details>
        </article>
        <div v-if="hasTask" class="task-panel">
          <div class="task-head">
            <span class="green-dot" />
            <span>{{ agent.task.documentTitle || '工作区' }}</span>
            <span class="time">{{ agent.task.phaseLabel || '处理中' }}</span>
            <template v-if="agent.task.taskId && !running &&
              agent.history.some((entry) => entry.task.taskId === agent.task.taskId)">
              <label><input v-model="selectedHistory" type="checkbox" :value="agent.task.taskId" />选择此轮</label>
              <button class="textbtn clear-task" @click="removeHistory([agent.task.taskId])">删除</button>
            </template>
          </div>

          <p v-if="!running" class="conversation-prompt">{{ agent.task.prompt }}</p>
          <details v-if="agent.task.tools.length || agent.task.stepsText" :key="agent.task.taskId + String(running)"
            :open="running" class="task-process">
            <summary>执行过程</summary>
            <p v-if="agent.task.stepsText" class="task-text">{{ agent.task.stepsText }}</p>
            <div v-if="agent.task.tools.length" class="tool-log">
            <div v-for="tool in agent.task.tools" :key="tool.callId" class="tool-row">
              <Icon
                :name="tool.status === 'running' ? 'loader' : tool.status === 'failed' ? 'warning' : 'check'"
                :class="{ spin: tool.status === 'running' }"
                :size="11"
              />
              <span class="name">{{ tool.title }}</span>
              <span class="summary">{{ tool.summary }}</span>
              <span class="status">{{
                tool.status === 'running' ? '进行中' : tool.status === 'failed' ? '失败' : '完成'
              }}</span>
            </div>
            </div>
          </details>

          <div v-if="agent.task.text" class="task-text">{{ agent.task.text }}</div>

          <div v-if="agent.task.clarification" class="clarify-box">
            <div class="q">{{ agent.task.clarification.question }}</div>
            <div v-if="agent.task.clarification.options.length" class="clarify-options">
              <button
                v-for="option in agent.task.clarification.options"
                :key="option"
                class="ghostbtn"
                @click="submitAnswer(option)"
              >
                {{ option }}
              </button>
            </div>
            <div class="clarify-input">
              <input
                v-model="answerText"
                type="text"
                placeholder="输入你的回答…"
                aria-label="澄清回答"
                @keydown.enter.prevent="submitAnswer()"
              />
              <button class="darkbtn" @click="submitAnswer()">回答</button>
            </div>
          </div>

          <div v-if="agent.task.status === 'reviewing' && agent.task.proposalId" class="task-result">
            <span class="title">修改建议已准备好</span>
            <span class="meta">目标：{{ agent.task.documentTitle }} · 需确认后才会写入</span>
            <div class="task-actions">
              <button class="darkbtn" @click="openReview"><Icon name="eye" :size="12" />查看差异</button>
              <button class="textbtn" @click="rejectProposal">放弃</button>
            </div>
          </div>

          <div v-if="agent.task.applied" class="task-result">
            <span class="title">{{ agent.task.applied.message }}</span>
            <span class="meta"
              >状态：{{ agent.task.phaseLabel }}</span
            >
            <div v-if="agent.task.status === 'applied'" class="task-actions">
              <button class="ghostbtn" @click="undoApplied">撤销编辑</button>
              <button v-if="agent.task.applied.transactionId" class="ghostbtn" @click="restoreApplied">
                恢复快照
              </button>
            </div>
          </div>

          <div v-if="agent.task.error" class="task-error">
            {{ agent.task.error.message }}
            <button v-if="agent.task.error.retryable" class="textbtn" @click="retry">重试</button>
          </div>
        </div>
      </div>

      <div
        v-if="agent.selectedAttachments.length || agent.selectedSources.length || showSelectionChip"
        class="chips"
      >
        <button
          v-if="showSelectionChip"
          type="button"
          class="chip selection-chip"
          :class="{ off: !agent.quoteSelection }"
          :title="
            agent.quoteSelection
              ? '发送时会把选中的这段文字一并交给 AI，点击可取消'
              : '点击把选中的这段文字一并交给 AI'
          "
          @click="agent.quoteSelection = !agent.quoteSelection"
        >
          <Icon :name="agent.quoteSelection ? 'check' : 'quote'" :size="10" />
          选中内容 · {{ selectionLength }} 字
        </button>
        <span v-for="item in agent.selectedAttachments" :key="item.attachmentId" class="chip attachment-chip">
          <button
            class="chip-thumb"
            :title="`预览 ${item.name}`"
            :aria-label="`预览 ${item.name}`"
            @click="previewAttachment(item)"
          >
            <img v-if="thumbnails[item.attachmentId]" :src="thumbnails[item.attachmentId]" :alt="item.name" />
            <Icon v-else name="image" :size="10" />
          </button>
          <button class="chip-title" :title="`预览 ${item.name}`" @click="previewAttachment(item)">
            {{ item.name }}
          </button>
          <button class="x" aria-label="移除附件" @click="agent.toggleAttachment(item.attachmentId)">
            <Icon name="x" :size="9" />
          </button>
        </span>
        <span v-for="source in agent.selectedSources" :key="source.sourceId" class="chip">
          <Icon
            :name="source.kind === 'web' ? 'globe' : source.kind === 'image' ? 'image' : 'file'"
            :size="10"
          />
          <button
            class="chip-title"
            :title="`查看 ${source.title} 的片段`"
            @click.stop="agent.openSourcePreview(source.sourceId)"
          >
            {{ source.title }}
          </button>
          <div class="role-picker" @focusout="onRoleFocusOut" @click.stop @keydown.esc.stop="roleMenuId = null">
            <button
              type="button"
              class="role-trigger"
              :aria-label="'参考用途：' + roleLabel(source.roles[0])"
              aria-haspopup="menu"
              :aria-expanded="roleMenuId === source.sourceId"
              @click.stop="toggleRoleMenu(source.sourceId)"
            >
              {{ roleLabel(source.roles[0]) }}
              <Icon name="chevron-down" :size="9" />
            </button>
            <div
              v-if="roleMenuId === source.sourceId"
              class="picker-menu role-menu"
              role="menu"
              aria-label="参考用途"
            >
              <div class="picker-heading" aria-hidden="true">参考用途</div>
              <button
                v-for="role in roleOptions"
                :key="role.value"
                type="button"
                role="menuitemradio"
                :aria-checked="source.roles[0] === role.value"
                tabindex="-1"
                @click.stop="changeRole(source.sourceId, role.value)"
              >
                <Icon :name="role.icon" :size="15" />
                <span class="picker-option-text"><span>{{ role.label }}</span></span>
                <Icon v-if="source.roles[0] === role.value" name="check" :size="14" />
              </button>
            </div>
          </div>
          <button class="x" aria-label="移除参考" @click="agent.toggleSource(source.sourceId)">
            <Icon name="x" :size="9" />
          </button>
        </span>
      </div>

      <textarea
        :value="running ? agent.task.prompt : agent.prompt"
        :readonly="running"
        @input="agent.prompt = ($event.target as HTMLTextAreaElement).value"
        class="ai-input"
        :placeholder="'让 AI 帮你整理思路、润色文字，或从这里开始写作…'"
        aria-label="向 AI 提问"
        @keydown="onKeydown"
      />

      <div class="ai-bottom">
        <button
          class="iconbtn"
          title="添加参考（可直接拖入或粘贴图片/文件）"
          aria-label="添加参考"
          @click.stop="toggleAttach"
        >
          <Icon name="plus" :size="15" />
        </button>
        <div class="approval-control" @focusout="onApprovalFocusOut" @click.stop>
          <button
            id="agent-approval"
            ref="approvalTrigger"
            type="button"
            class="picker-trigger"
            :class="{ 'full-access': approvalMode === 'full_access' }"
            :aria-label="'AI 审批权限，当前为' + approvalOptions[approvalMode].label"
            aria-haspopup="menu"
            :aria-expanded="approvalOpen"
            :aria-controls="approvalOpen ? 'agent-approval-menu' : undefined"
            :aria-disabled="updatingApproval || !settings.loaded"
            @click="toggleApproval"
            @keydown.down.prevent="!approvalOpen && toggleApproval()"
            @keydown.esc="approvalOpen && onMenuKeydown($event, closeApprovalMenu)"
          >
            {{ approvalOptions[approvalMode].label }}
            <Icon name="chevron-down" :size="10" />
          </button>
          <div
            v-if="approvalOpen"
            id="agent-approval-menu"
            ref="approvalMenu"
            class="picker-menu"
            role="menu"
            aria-label="AI 审批权限"
            @keydown="onMenuKeydown($event, closeApprovalMenu)"
          >
            <div class="picker-heading" aria-hidden="true">AI 审批权限</div>
            <button
              v-for="(option, mode) in approvalOptions"
              :key="mode"
              type="button"
              role="menuitemradio"
              :aria-checked="approvalMode === mode"
              :class="{ 'full-access': mode === 'full_access' }"
              tabindex="-1"
              @click="changeApproval(mode)"
            >
              <Icon :name="option.icon" :size="15" />
              <span class="picker-option-text">
                <span>{{ option.label }}</span>
                <small>{{ option.description }}</small>
              </span>
              <Icon v-if="approvalMode === mode" name="check" :size="14" />
            </button>
          </div>
        </div>
        <button
          class="iconbtn web-toggle"
          :class="{ on: webEnabled }"
          :title="webEnabled ? '联网已开启，点击管理' : '联网已关闭，点击开启检索与抓取'"
          :aria-label="webEnabled ? '联网已开启' : '联网已关闭'"
          @click.stop="ui.modal = 'web'"
        >
          <Icon name="globe" :size="14" />
        </button>
        <span class="ai-shortcut">Enter 发送 · Shift Enter 换行</span>
        <div class="provider-control" @focusout="onProviderFocusOut" @click.stop>
          <button
            ref="providerTrigger"
            type="button"
            class="picker-trigger provider-trigger"
            aria-label="切换模型"
            aria-haspopup="menu"
            :aria-expanded="providerOpen"
            :aria-controls="providerOpen ? 'agent-provider-menu' : undefined"
            :disabled="!agent.providers.length"
            @click="toggleProvider"
            @keydown.down.prevent="!providerOpen && toggleProvider()"
            @keydown.esc="providerOpen && onMenuKeydown($event, closeProviderMenu)"
          >
            <span class="online-dot" :class="{ off: !providerReady }" />
            <span class="provider-label" v-if="agent.selectedProvider">
              {{ agent.selectedProvider.name }} · {{ agent.selectedProvider.model }}
            </span>
            <span class="provider-label" v-else>未配置模型</span>
            <Icon name="chevron-down" :size="10" />
          </button>
          <div
            v-if="providerOpen"
            id="agent-provider-menu"
            ref="providerMenu"
            class="picker-menu provider-menu"
            role="menu"
            aria-label="切换模型"
            @keydown="onMenuKeydown($event, closeProviderMenu)"
          >
            <div class="picker-heading-row">
              <div class="picker-heading" aria-hidden="true">切换模型</div>
              <button type="button" class="picker-config" title="打开模型服务设置" @click="openProviderSettings">
                模型配置
              </button>
            </div>
            <button
              v-for="provider in agent.providers"
              :key="provider.providerId"
              type="button"
              role="menuitemradio"
              :aria-checked="agent.selectedProvider?.providerId === provider.providerId"
              tabindex="-1"
              @click="changeProvider(provider.providerId)"
            >
              <Icon name="sparkles" :size="15" />
              <span class="picker-option-text provider-option-text">
                <span>{{ provider.name }}</span>
                <small>{{ provider.model }}</small>
              </span>
              <Icon v-if="agent.selectedProvider?.providerId === provider.providerId" name="check" :size="14" />
            </button>
          </div>
        </div>
        <button
          class="send-btn"
          :class="{ stop: running }"
          :disabled="updatingApproval && !running"
          :title="running ? '停止任务' : '发送'"
          :aria-label="running ? '停止任务' : '发送'"
          @click="send"
        >
          <Icon :name="running ? 'stop' : 'arrow-up'" :size="15" />
        </button>
      </div>

      <div class="quick-prompts">
        <button @click="usePrompt('帮我润色当前文档的开头')">润色文字</button>
        <button @click="usePrompt('为当前文档提炼一段摘要')">提炼摘要</button>
        <button @click="usePrompt('根据当前文档继续写作，延续现有语气')">继续写作</button>
        <button class="predict-btn" :disabled="!settings.settings.prediction.enabled" @click="predict">
          <Icon name="wand" :size="11" />续写一句
        </button>
      </div>

      <div v-if="attachOpen" class="attach-popup" @click.stop>
        <button @click="pickImages">
          <Icon name="image" :size="14" />添加图片<span>PNG / JPEG / WebP</span>
        </button>
        <button @click="pickFile">
          <Icon name="file" :size="14" />参考文件<span>MD / TXT / DOCX / PDF</span>
        </button>
        <button @click="addCurrentDocument">
          <Icon name="file-plus" :size="14" />当前文档<span>作为事实依据</span>
        </button>
        <button @click="openUrlInput">
          <Icon name="globe" :size="14" />网页链接<span>只读取公开正文</span>
        </button>
      </div>

      <div v-if="urlOpen" class="attach-popup url-popup" @click.stop>
        <label>读取公开网页作为参考</label>
        <input
          v-model="urlValue"
          type="url"
          placeholder="https://example.com/article"
          @keydown.enter.prevent="confirmUrl"
        />
        <div class="url-actions">
          <button class="textbtn" @click="urlOpen = false">取消</button>
          <button class="darkbtn" @click="confirmUrl">读取</button>
        </div>
        <p>仅获取正文文本，不加载脚本，不携带登录信息。</p>
      </div>
    </div>

    <Teleport to="body">
      <AttachmentPreview
        v-if="agent.previewOpen && agent.previewSource"
        :key="agent.previewSource.sourceId"
        :source="agent.previewSource"
        @close="agent.closeSourcePreview()"
        @remove="removePreviewSource()"
      />
    </Teleport>
  </div>
</template>

<style scoped>
.approval-control {
  position: relative;
  flex: none;
  --full-access-text: #a14e24;
}

:global(:root[data-theme='dark'] .approval-control) {
  --full-access-text: #efab7f;
}

.picker-trigger {
  display: flex;
  align-items: center;
  gap: 5px;
  min-height: 25px;
  padding: 0 8px;
  border-radius: 14px;
  background: var(--side);
  color: var(--soft);
  font-size: 11px;
  white-space: nowrap;
}

.picker-trigger:hover,
.picker-trigger[aria-expanded='true'] {
  background: var(--hover);
  color: var(--text);
}

.picker-trigger[aria-disabled='true'] {
  opacity: 0.65;
}

.picker-menu {
  position: absolute;
  bottom: calc(100% + 7px);
  left: 0;
  z-index: 31;
  width: min(276px, calc(100vw - 100px));
  padding: 5px;
  border: 1px solid var(--line);
  border-radius: 13px;
  background: var(--card);
  box-shadow: var(--shadow-strong);
}

.picker-heading {
  padding: 6px 9px;
  color: var(--soft);
  font-size: 10px;
}

.picker-heading-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding-right: 5px;
}

/* 覆盖 .picker-menu button 的三栏 grid，让它成为一个内联小按钮 */
.picker-menu .picker-config {
  display: inline-flex;
  align-items: center;
  gap: 3px;
  width: auto;
  padding: 3px 8px;
  border: 1px solid var(--line);
  border-radius: 6px;
  background: transparent;
  color: var(--soft);
  font-size: 10px;
  white-space: nowrap;
}

.picker-menu .picker-config:hover {
  background: var(--hover);
  color: var(--text);
}

.picker-menu button {
  display: grid;
  grid-template-columns: 16px minmax(0, 1fr) 14px;
  gap: 8px;
  align-items: start;
  width: 100%;
  padding: 7px 9px;
  border-radius: 8px;
  color: var(--text);
  font-size: 12px;
  text-align: left;
}

.picker-menu button[aria-checked='true'] {
  background: var(--selection);
}

.picker-menu button:hover,
.picker-menu button:focus-visible {
  background: var(--hover);
}

.picker-trigger.full-access,
.picker-menu .full-access {
  color: var(--full-access-text);
}

.web-toggle.on {
  color: var(--accent);
  background: color-mix(in srgb, var(--accent) 12%, transparent);
}

.picker-option-text {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.picker-option-text small {
  color: var(--soft);
  font-size: 10px;
  line-height: 1.5;
}

.provider-control {
  position: relative;
  min-width: 0;
  margin-left: auto;
}

.provider-trigger {
  max-width: 100%;
}

.provider-trigger svg {
  flex-shrink: 0;
}

.provider-label {
  overflow: hidden;
  text-overflow: ellipsis;
}

.provider-menu {
  right: 0;
  left: auto;
  max-height: min(260px, 55vh);
  overflow-y: auto;
}

.provider-option-text {
  overflow-wrap: anywhere;
}

.history-actions {
  display: flex;
  gap: 10px;
  justify-content: flex-end;
}
.history-turn {
  margin-bottom: 10px;
}
.conversation-prompt {
  font-weight: 600;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}
.task-process {
  font-size: 11px;
  color: var(--muted);
}
.task-process summary {
  cursor: pointer;
}
.history-step {
  margin: 4px 0;
}

.chips {
  display: flex;
  gap: 5px;
  flex-wrap: wrap;
  padding: 2px 0 6px;
}

/* 选中内容 chip：默认随消息发给模型，点一下取消 */
.selection-chip {
  cursor: pointer;
  font-size: 9px;
  color: var(--soft);
}

.selection-chip.off {
  background: transparent;
  color: var(--muted);
}

.selection-chip.off:hover {
  color: var(--text);
}

/* 参考用途：与「切换模型」同一套 picker 弹层 */
.role-picker {
  position: relative;
  display: inline-flex;
}

.role-trigger {
  display: inline-flex;
  align-items: center;
  gap: 2px;
  max-width: 84px;
  padding: 0;
  border: 0;
  background: transparent;
  color: var(--muted);
  font-size: 9px;
  white-space: nowrap;
}

.role-trigger:hover {
  color: var(--text);
}

.role-trigger svg {
  width: 9px;
  height: 9px;
  flex: none;
}

.role-menu {
  left: auto;
  right: 0;
  width: 178px;
}

.clarify-input {
  display: flex;
  gap: 8px;
}

.clarify-input input {
  flex: 1;
  height: 30px;
  border: 1px solid var(--line);
  border-radius: 6px;
  padding: 0 9px;
  font-size: 11px;
  background: var(--page);
}

.attach-popup {
  position: absolute;
  bottom: 96px;
  left: 16px;
  z-index: 30;
  min-width: 220px;
  border: 1px solid var(--line);
  background: var(--card);
  border-radius: 9px;
  box-shadow: 0 12px 40px rgba(0, 0, 0, 0.12);
  padding: 6px;
}

.attach-popup button {
  width: 100%;
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 9px;
  border-radius: 5px;
  font-size: 11px;
  text-align: left;
}

.attach-popup button span {
  margin-left: auto;
  font-size: 9px;
  color: var(--muted);
}

.url-popup {
  width: 300px;
  padding: 12px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.url-popup label {
  font-size: 10px;
  color: var(--soft);
}

.url-popup input {
  height: 30px;
  border: 1px solid var(--line);
  border-radius: 6px;
  padding: 0 9px;
  font-size: 11px;
  background: var(--page);
}

.url-popup p {
  margin: 0;
  font-size: 9px;
  color: var(--muted);
}

.url-actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}

.predict-btn {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  margin-left: auto;
}

.quick-prompts {
  align-items: center;
}

.chip-title {
  border: 0;
  background: transparent;
  padding: 0;
  font-size: 9px;
  color: inherit;
  max-width: 120px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.chip-thumb {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 18px;
  height: 18px;
  padding: 0;
  border: 1px solid var(--line);
  border-radius: 3px;
  background: var(--page);
  overflow: hidden;
  cursor: zoom-in;
}

.chip-thumb img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.clear-task {
  margin-left: 6px;
  font-size: 9px;
}

.chip-title:hover {
  background: transparent;
  color: var(--accent);
}








</style>
