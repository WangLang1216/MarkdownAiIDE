<script setup lang="ts">
/**
 * 应用外壳：三栏布局、全局快捷键、事件订阅与恢复草稿提示。
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { brandIcon } from './lib/brandIcon'
import { useSettingsStore } from './stores/settings'
import { useDocumentsStore } from './stores/documents'
import { useWorkspaceStore } from './stores/workspace'
import { useAgentStore } from './stores/agent'
import { useUiStore } from './stores/ui'
import { useUpdatesStore } from './stores/updates'
import { editorApi } from './lib/editorApi'
import { closeTabWithConfirm, newDocument, openDocument, saveActive, saveAsActive } from './lib/actions'
import TopBar from './shell/TopBar.vue'
import LeftPanel from './panels/LeftPanel.vue'
import OutlinePanel from './panels/OutlinePanel.vue'
import Resizer from './shell/Resizer.vue'
import CenterPanel from './shell/CenterPanel.vue'
import AppearanceModal from './shell/AppearanceModal.vue'
import ProviderModal from './shell/ProviderModal.vue'
import WebAccessModal from './shell/WebAccessModal.vue'
import ShortcutsModal from './shell/ShortcutsModal.vue'
import AboutModal from './shell/AboutModal.vue'
import ImagePreview from './shell/ImagePreview.vue'
import ClosePrompt from './shell/ClosePrompt.vue'
import ReviewDialog from './shell/ReviewDialog.vue'
import ConfirmDialog from './shell/ConfirmDialog.vue'
import ToastHost from './shell/ToastHost.vue'
import UpdateModal from './shell/UpdateModal.vue'
import Icon from './components/Icon.vue'

const settings = useSettingsStore()
const documents = useDocumentsStore()
const workspace = useWorkspaceStore()
const agent = useAgentStore()
const ui = useUiStore()
const updates = useUpdatesStore()

const ready = ref(false)
const unsubscribers: Array<() => void> = []
let workspaceTimer = 0

const appStyle = computed(() => ({
  // 收缩后左侧栏只占一条图标轨，专注模式下仍按正常宽度显示
  '--left': `${ui.leftCollapsed && !ui.focusMode ? 46 : ui.leftWidth}px`,
  '--right': `${ui.rightWidth}px`,
  '--editor-zoom': String(ui.zoom / 100)
}))

/** 专注模式下允许把左侧元素区整个收起，正文直接占满窗口 */
const leftPanelVisible = computed(() => !(ui.focusMode && ui.focusLeftHidden))

// 启动页图标跟随主题：浅色用白底、深色用深色底
const appIcon = computed(() => brandIcon(settings.isDark))

const recoveryList = computed(() => documents.recoveries.slice(0, 3))

// 切换文稿时按标签自身的只读标记决定是否只读：外部打开/拖入的文稿保持只读，
// 普通文稿的手动锁定只在当次阅读生效，不跨标签延续
watch(
  () => documents.activeId,
  () => ui.setLocked(documents.activeTab?.readOnly ?? false)
)

/** 将桌面进程广播分发给相应状态库，并登记取消订阅回调。 */
function subscribe(): void {
  unsubscribers.push(
    window.api.on.updateChanged((state) => { updates.state = state }),
    window.api.on.agentEvent((event) => agent.handleEvent(event)),
    window.api.on.documentChanged((event) => documents.applySnapshot(event.snapshot, event.origin)),
    window.api.on.documentConflict((event) => documents.setConflict(event.conflict)),
    window.api.on.documentOpened((snapshot) => {
      // 外部打开（双击文件、第二实例）必须立刻成为当前文稿并进入只读状态，
      // 同时让侧栏定位到它，避免误改工作区外的文件
      documents.upsertFromOutside(snapshot, true)
      workspace.revealDocument(snapshot.workspaceId, snapshot.relativePath)
    }),
    window.api.on.settingsChanged((next) => {
      settings.settings = next
      settings.apply()
      void settings.refreshThemeCss()
    }),
    window.api.on.toast((event) => ui.toast(event.message, event.tone))
  )
  unsubscribers.push(
    window.api.on.workspaceChanged(() => {
      window.clearTimeout(workspaceTimer)
      workspaceTimer = window.setTimeout(() => {
        void workspace.load()
      }, 320)
    })
  )
}

function onKeydown(event: KeyboardEvent): void {
  const primary = event.ctrlKey || event.metaKey
  const key = event.key.toLowerCase()
  if (event.key === 'Escape') {
    if (ui.findOpen) ui.findOpen = false
    else if (ui.modal) ui.modal = null
    else if (ui.reviewOpen) ui.reviewOpen = false
    else if (ui.aiCollapsed === false) {
      // 保持面板，不强制收起
    }
    return
  }
  if (!primary) return
  if (key === 'n') {
    event.preventDefault()
    void newDocument()
  } else if (key === 'o') {
    event.preventDefault()
    void openDocument()
  } else if (key === 's') {
    event.preventDefault()
    if (event.shiftKey) void saveAsActive()
    else void saveActive()
  } else if (key === 'w') {
    event.preventDefault()
    const tab = documents.activeTab
    if (tab) void closeTabWithConfirm(tab)
  } else if (key === 'f' && !event.shiftKey) {
    event.preventDefault()
    if (documents.activeTab) ui.findOpen = true
  } else if (key === 'b') {
    event.preventDefault()
    editorApi.current?.wrapSelection('bold')
  } else if (key === 'i' && !event.shiftKey) {
    event.preventDefault()
    editorApi.current?.wrapSelection('italic')
  } else if (key === 'u' && !event.shiftKey) {
    event.preventDefault()
    editorApi.current?.wrapSelection('underline')
  }
}

async function restoreRecovery(documentId: string): Promise<void> {
  try {
    await documents.restoreRecovery(documentId)
    await documents.flush(documentId)
  } catch (error) {
    ui.toast((error as Error).message || '恢复失败', 'error')
  }
}

async function discardRecoveries(): Promise<void> {
  for (const entry of [...documents.recoveries]) {
    await documents.discardRecovery(entry.documentId).catch(() => undefined)
  }
  ui.toast('已忽略未保存草稿', 'info')
}

onMounted(async () => {
  settings.initSystemTheme()
  try {
    await settings.load()
    // 先订阅再加载状态：冷启动时主进程可能正在把「双击打开」的文稿推过来，
    // 订阅晚了这条事件会丢，界面就停在上次会话的文稿上。
    subscribe()
    await documents.hydrate()
    await Promise.all([agent.hydrate(), workspace.load()])
    // 通知主进程可以投递排队中的外部打开请求
    window.api.app.rendererReady()
    void window.api.update.state().then((state) => { updates.state = state }).catch(() => undefined)
    window.addEventListener('keydown', onKeydown)
    ready.value = true
    document.addEventListener('dragover', (event) => event.preventDefault())
    document.addEventListener('drop', (event) => event.preventDefault())
  } catch (error) {
    ui.toast((error as Error).message || '应用初始化失败', 'error', 6000)
    ready.value = true
  }
})

onBeforeUnmount(() => {
  window.clearTimeout(workspaceTimer)
  for (const unsubscribe of unsubscribers) unsubscribe()
  window.removeEventListener('keydown', onKeydown)
})
</script>

<template>
  <div v-if="!ready" class="splash">
    <img class="splash-icon" :src="appIcon" alt="小彭友" width="56" height="56" />
    <p>正在准备你的写作空间…</p>
  </div>

  <div v-else class="app" :class="{ 'app-focus': ui.focusMode }" :style="appStyle">
    <TopBar v-if="!ui.focusMode" />

    <div v-if="recoveryList.length" class="recovery-banner">
      <Icon name="history" :size="14" />
      <span>发现 {{ documents.recoveries.length }} 份未保存草稿</span>
      <button
        v-for="entry in recoveryList"
        :key="entry.documentId"
        class="recovery-action"
        @click="restoreRecovery(entry.documentId)"
      >
        恢复《{{ entry.title }}》
      </button>
      <button class="recovery-dismiss" @click="discardRecoveries">忽略</button>
    </div>

    <main class="workspace" :class="ui.workspaceClass">
      <LeftPanel v-if="leftPanelVisible" :focus="ui.focusMode" />
      <Resizer v-if="leftPanelVisible" side="left" />
      <template v-if="ui.outlineVisible && ui.outlineSide === 'left'">
        <OutlinePanel />
        <Resizer side="outline-left" />
      </template>
      <CenterPanel />
      <template v-if="ui.outlineVisible && ui.outlineSide === 'right'">
        <Resizer side="right" />
        <OutlinePanel />
      </template>
    </main>

    <AppearanceModal v-if="ui.modal === 'appearance'" />
    <ProviderModal v-if="ui.modal === 'providers'" />
    <WebAccessModal v-if="ui.modal === 'web'" />
    <ShortcutsModal v-if="ui.modal === 'shortcuts'" />
    <AboutModal v-if="ui.modal === 'about'" />
    <UpdateModal v-if="ui.modal === 'update'" />
    <ImagePreview />
    <ClosePrompt />
    <ReviewDialog />
    <ConfirmDialog />
    <ToastHost />
  </div>
</template>

<style scoped>
.splash {
  height: 100vh;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 16px;
  color: var(--muted);
  font-size: 12px;
}

.splash-icon {
  width: 56px;
  height: 56px;
  border-radius: 13px;
  /* 浅色主题下白底图标与页面同色，需要一圈细描边留住卡片轮廓 */
  box-shadow:
    0 0 0 1px var(--line),
    0 10px 30px rgba(0, 0, 0, 0.12);
  user-select: none;
  -webkit-user-drag: none;
}

:root[data-theme='dark'] .splash-icon {
  box-shadow:
    0 0 0 1px rgba(255, 255, 255, 0.08),
    0 10px 30px rgba(0, 0, 0, 0.45);
}

.recovery-banner {
  position: fixed;
  /* 必须落在 .editor-toolbar 下方：工具栏整条是 -webkit-app-region: drag 的窗口拖拽区，
     提示条一旦压上去，鼠标事件会被窗口拖拽吃掉，整块按钮都点不动 */
  top: calc(var(--topbar-height) + var(--toolbar-height) + 8px);
  /* 用左右 0 + 自动外边距居中，不用 translateX(-50%)：
     带 transform 的浮层会让 Electron 的可拖拽区域与命中区域对不齐 */
  left: 0;
  right: 0;
  width: fit-content;
  margin: 0 auto;
  z-index: 55;
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 8px 14px;
  border: 1px solid var(--line);
  background: var(--card);
  border-radius: 9px;
  box-shadow: 0 10px 36px rgba(0, 0, 0, 0.1);
  font-size: 11px;
  color: var(--soft);
  max-width: calc(100vw - 80px);
  flex-wrap: wrap;
  /* 浮层落在 .editor-toolbar 的 -webkit-app-region: drag 区域内，
     不显式声明 no-drag 的话鼠标事件会被窗口拖拽吃掉，按钮点不动 */
  -webkit-app-region: no-drag;
}

/* 专注模式隐藏了顶部栏，工具栏顶到窗口最上面，提示条跟着上移 */
.app-focus .recovery-banner {
  top: calc(var(--toolbar-height) + 8px);
}

.recovery-action {
  font-size: 10px;
  color: color-mix(in srgb, var(--accent) 80%, var(--text));
  border: 1px solid color-mix(in srgb, var(--accent) 30%, var(--line));
  border-radius: 5px;
  padding: 3px 8px;
  max-width: 220px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.recovery-dismiss {
  font-size: 10px;
  color: var(--muted);
  margin-left: 4px;
}
</style>
