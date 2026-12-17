/**
 * Tauri 2 渲染端适配层：保持与 Electron preload 完全一致的 `window.api` 形状。
 *
 * Electron 构建由 `src/preload/index.ts` 注入 `window.api`；Tauri 构建在
 * `src/renderer/main.ts` 挂载应用前调用 `installTauriApi()`，把同一份
 * `DesktopAPI` 契约映射到 Rust commands 与事件广播。
 */

import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import type { AppEvent, DesktopAPI, EditorRequest, EditorResponse } from '@shared/ipc'
import type { TaskEvent } from '@shared/types'
import type { UpdateState } from '@shared/update'

/** 主进程广播事件名，与 `src-tauri/src/events.rs` 一一对应。 */
export const TAURI_EVENTS = {
  agent: 'moye://agent-event',
  workspaceChanged: 'moye://workspace-changed',
  documentChanged: 'moye://document-changed',
  documentConflict: 'moye://document-conflict',
  documentOpened: 'moye://document-opened',
  settingsChanged: 'moye://settings-changed',
  toast: 'moye://toast',
  closeRequested: 'moye://close-requested',
  updateChanged: 'moye://update-changed',
  editorRequest: 'moye://editor-request'
} as const

interface BridgeErrorPayload {
  code?: string
  message?: string
  retryable?: boolean
  details?: string
}

/** 判断当前是否运行在 Tauri WebView 中。 */
export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window
}

function toError(raw: unknown): Error & BridgeErrorPayload {
  if (raw && typeof raw === 'object') {
    const info = raw as BridgeErrorPayload
    const error = new Error(info.message || '桌面操作失败') as Error & BridgeErrorPayload
    error.code = info.code ?? 'UNKNOWN'
    error.retryable = Boolean(info.retryable)
    if (info.details) error.details = info.details
    return error
  }
  const text = typeof raw === 'string' ? raw : '桌面操作失败'
  const error = new Error(text) as Error & BridgeErrorPayload
  error.code = 'UNKNOWN'
  error.retryable = false
  return error
}

async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(command, args)
  } catch (raw) {
    throw toError(raw)
  }
}

function bytesToArray(bytes: ArrayBuffer): number[] {
  return Array.from(new Uint8Array(bytes))
}

/** 订阅主进程事件，返回与 Electron 版本一致的同步取消函数。 */
function subscribe<T>(eventName: string, listener: (payload: T) => void): () => void {
  let disposed = false
  let unlisten: (() => void) | null = null
  void listen<T>(eventName, (event) => listener(event.payload))
    .then((off) => {
      if (disposed) off()
      else unlisten = off
    })
    .catch(() => undefined)
  return () => {
    disposed = true
    unlisten?.()
    unlisten = null
  }
}

/** 构造 Tauri 版 DesktopAPI。 */
export function createTauriApi(): DesktopAPI {
  const api: DesktopAPI = {
    update: {
      state: () => call<UpdateState>('update_state'),
      check: () => call<UpdateState>('update_check'),
      download: () => call<UpdateState>('update_download'),
      install: () => call<void>('update_install')
    },
    app: {
      info: () => call('app_info'),
      openExternal: (url) => call('app_open_external', { url }),
      windowControl: (action) => call('app_window_control', { action }),
      openUserData: () => call('app_open_user_data'),
      chooseDirectory: (title) => call('app_choose_directory', { title }),
      readClipboardText: () => call('app_read_clipboard_text'),
      writeClipboardText: (text) => call('app_write_clipboard_text', { text }),
      writeClipboardImage: (src) => call('app_write_clipboard_image', { src }),
      applyFileIcon: (id) => call('app_apply_file_icon', { id }),
      pathForFile: (file) => {
        const value = file as { path?: string; name?: string } | null
        return typeof value?.path === 'string' ? value.path : ''
      },
      resolveClose: (action, remember) => call('app_resolve_close', { action, remember }),
      rendererReady: () => {
        void call('app_renderer_ready').catch(() => undefined)
      }
    },
    documents: {
      openDialog: () => call('documents_open_dialog'),
      openPath: (path) => call('documents_open_path', { path }),
      openDropped: (path) => call('documents_open_dropped', { path }),
      newDocument: (input) => call('documents_new', { input: input ?? {} }),
      snapshot: (documentId) => call('documents_snapshot', { documentId }),
      update: (documentId, text, baseRevision) =>
        call('documents_update', { documentId, text, baseRevision }),
      save: (documentId, expectedRevision) => call('documents_save', { documentId, expectedRevision }),
      saveAs: (documentId) => call('documents_save_as', { documentId }),
      close: (documentId) => call('documents_close', { documentId }),
      listOpen: () => call('documents_list_open'),
      reorderOpen: (documentIds) => call('documents_reorder_open', { ids: documentIds }),
      recent: () => call('documents_recent'),
      resolveConflict: (documentId, choice) => call('documents_resolve_conflict', { documentId, choice }),
      recoveryList: () => call('documents_recovery_list'),
      recoveryRestore: (documentId) => call('documents_recovery_restore', { documentId }),
      recoveryDiscard: (documentId) => call('documents_recovery_discard', { documentId }),
      inlineImages: (documentId, urls) => call('documents_inline_images', { documentId, urls }),
      pickImage: (documentId) => call('documents_pick_image', { documentId }),
      pickImageData: () => call('documents_pick_image_data'),
      saveImage: (documentId, name, mime, bytes) =>
        call('documents_save_image', { documentId, name, mime, bytes: bytesToArray(bytes) })
    },
    workspace: {
      current: () => call('workspace_current'),
      roots: () => call('workspace_roots'),
      openDialog: () => call('workspace_open_dialog'),
      addDialog: () => call('workspace_add_dialog'),
      addRoot: (path) => call('workspace_add_root', { path }),
      removeRoot: (workspaceId) => call('workspace_remove_root', { workspaceId }),
      activateRoot: (workspaceId) => call('workspace_activate_root', { workspaceId }),
      openPath: (path) => call('workspace_open_path', { path }),
      tree: () => call('workspace_tree'),
      readFile: (relativePath, workspaceId) => call('workspace_read_file', { relativePath, workspaceId }),
      createFile: (input) => call('workspace_create_file', { input }),
      imagePreview: (relativePath, workspaceId) =>
        call('workspace_image_preview', { relativePath, workspaceId }),
      createFolder: (relativePath, workspaceId) =>
        call('workspace_create_folder', { relativePath, workspaceId }),
      rename: (from, to, workspaceId) => call('workspace_rename', { from, to, workspaceId }),
      move: (from, toDir, workspaceId) => call('workspace_move', { from, toDir, workspaceId }),
      remove: (relativePath, workspaceId) => call('workspace_remove', { relativePath, workspaceId }),
      search: (query, limit, workspaceId) => call('workspace_search', { query, limit, workspaceId }),
      reveal: (relativePath, workspaceId) => call('workspace_reveal', { relativePath, workspaceId }),
      openFolder: (relativePath, workspaceId) => call('workspace_open_folder', { relativePath, workspaceId }),
      recent: () => call('workspace_recent')
    },
    settings: {
      get: () => call('settings_get'),
      update: (patch) => call('settings_update', { patch }),
      reset: () => call('settings_reset')
    },
    providers: {
      list: () => call('providers_list'),
      save: (input) => call('providers_save', { input }),
      remove: (providerId) => call('providers_remove', { providerId }),
      test: (providerId) => call('providers_test', { providerId }),
      setDefault: (providerId) => call('providers_set_default', { providerId })
    },
    web: {
      status: () => call('web_status'),
      saveSecret: (secret) => call('web_save_secret', { secret }),
      clearSecret: () => call('web_clear_secret'),
      test: (query) => call('web_test', { query })
    },
    agent: {
      start: (input) => call('agent_start', { input }),
      cancel: (taskId) => call('agent_cancel', { taskId }),
      answer: (answer) => call('agent_answer', { answer }),
      snapshot: (taskId) => call('agent_snapshot', { taskId }),
      history: (documentId, offset) => call('agent_history', { documentId, offset }),
      deleteHistory: (documentId, ids) => call('agent_delete_history', { documentId, ids })
    },
    changes: {
      review: (changeSetId) => call('changes_review', { changeSetId }),
      accept: (changeSetId, proposalDigest, documentId) =>
        call('changes_accept', { changeSetId, proposalDigest, documentId }),
      reject: (changeSetId, documentId) => call('changes_reject', { changeSetId, documentId }),
      restore: (transactionId) => call('changes_restore', { transactionId }),
      list: () => call('changes_list')
    },
    attachments: {
      addFromDialog: () => call('attachments_add_from_dialog'),
      addFromBytes: (name, mime, bytes) =>
        call('attachments_add_from_bytes', { name, mime, bytes: bytesToArray(bytes) }),
      list: () => call('attachments_list'),
      remove: (attachmentId) => call('attachments_remove', { attachmentId }),
      dataUrl: (attachmentId) => call('attachments_data_url', { attachmentId })
    },
    references: {
      add: (input) => call('references_add', { input }),
      addFileDialog: () => call('references_add_file_dialog'),
      addFromBytes: (name, bytes) => call('references_add_from_bytes', { name, bytes: bytesToArray(bytes) }),
      list: () => call('references_list'),
      remove: (sourceId) => call('references_remove', { sourceId }),
      preview: (sourceId, offset) => call('references_preview', { sourceId, offset }),
      previewPdf: async (sourceId) => {
        const raw = await call<number[] | null>('references_preview_pdf', { sourceId })
        return raw ? new Uint8Array(raw) : null
      },
      setRoles: (sourceId, roles) => call('references_set_roles', { sourceId, roles })
    },
    styles: {
      list: () => call('styles_list'),
      save: (input) => call('styles_save', { input }),
      remove: (profileId) => call('styles_remove', { profileId })
    },
    prediction: {
      request: (input) => call('prediction_request', { input }),
      cancel: (requestId) => call('prediction_cancel', { requestId })
    },
    themes: {
      list: () => call('themes_list'),
      import: () => call('themes_import'),
      activate: (themeId) => call('themes_activate', { themeId }),
      remove: (themeId) => call('themes_remove', { themeId }),
      css: (themeId) => call('themes_css', { themeId })
    },
    exports: {
      saveHtml: (html, suggestedName) => call('exports_save_html', { html, suggestedName }),
      saveMarkdown: (text, suggestedName) => call('exports_save_markdown', { text, suggestedName }),
      saveMarkdownBundle: (documentId, text, suggestedName) =>
        call('exports_save_markdown_bundle', { documentId, text, suggestedName }),
      saveMarkdownInline: (documentId, text, suggestedName) =>
        call('exports_save_markdown_inline', { documentId, text, suggestedName }),
      savePdf: (input) => call('exports_save_pdf', { input }),
      pandocStatus: () => call('exports_pandoc_status'),
      pandocConvert: (input) => call('exports_pandoc_convert', { input })
    },
    bridge: {
      onRequest: (handler) =>
        subscribe<EditorRequest>(TAURI_EVENTS.editorRequest, (request) => {
          void Promise.resolve(handler(request))
            .then((response) => call('bridge_respond', { response }))
            .catch((error: unknown) => {
              const response: EditorResponse = {
                requestId: request.requestId,
                ok: false,
                error: {
                  code: 'UNKNOWN',
                  message: error instanceof Error ? error.message : '编辑器处理失败'
                }
              }
              void call('bridge_respond', { response }).catch(() => undefined)
            })
        }),
      respond: (response) => {
        void call('bridge_respond', { response }).catch(() => undefined)
      }
    },
    on: {
      agentEvent: (listener) => subscribe<TaskEvent>(TAURI_EVENTS.agent, listener),
      workspaceChanged: (listener) =>
        subscribe<Extract<AppEvent, { type: 'workspace-changed' }>>(TAURI_EVENTS.workspaceChanged, listener),
      documentChanged: (listener) =>
        subscribe<Extract<AppEvent, { type: 'document-changed' }>>(TAURI_EVENTS.documentChanged, listener),
      documentConflict: (listener) =>
        subscribe<Extract<AppEvent, { type: 'document-conflict' }>>(TAURI_EVENTS.documentConflict, listener),
      updateChanged: (listener) => subscribe<UpdateState>(TAURI_EVENTS.updateChanged, listener),
      settingsChanged: (listener) => subscribe(TAURI_EVENTS.settingsChanged, listener),
      documentOpened: (listener) => subscribe(TAURI_EVENTS.documentOpened, listener),
      closeRequested: (listener) => subscribe<void>(TAURI_EVENTS.closeRequested, () => listener()),
      toast: (listener) => subscribe<Extract<AppEvent, { type: 'toast' }>>(TAURI_EVENTS.toast, listener)
    }
  }
  return api
}

/**
 * 在 Tauri 中把系统文件拖放桥接为 DOM 自定义事件，供标签栏/编辑器复用现有交互。
 * Tauri 默认接管 WebView 文件拖放，不触发 HTML5 `drop` 的 FileList。
 */
export interface TauriFileDropDetail {
  type: 'enter' | 'over' | 'drop' | 'leave'
  paths: string[]
  position: { x: number; y: number }
}

export function installTauriDragBridge(): () => void {
  let unlisten: (() => void) | null = null
  let disposed = false
  void getCurrentWebview()
    .onDragDropEvent((event) => {
      const payload = event.payload
      let detail: TauriFileDropDetail | null = null
      if (payload.type === 'enter') {
        detail = { type: 'enter', paths: payload.paths, position: payload.position }
      } else if (payload.type === 'over') {
        detail = { type: 'over', paths: [], position: payload.position }
      } else if (payload.type === 'drop') {
        detail = { type: 'drop', paths: payload.paths, position: payload.position }
      } else if (payload.type === 'leave') {
        detail = { type: 'leave', paths: [], position: { x: 0, y: 0 } }
      }
      if (detail) {
        window.dispatchEvent(new CustomEvent<TauriFileDropDetail>('moye:tauri-drop', { detail }))
      }
    })
    .then((off) => {
      if (disposed) off()
      else unlisten = off
    })
    .catch(() => undefined)
  return () => {
    disposed = true
    unlisten?.()
    unlisten = null
  }
}

/** 在 Tauri WebView 中安装 `window.api`，Electron 环境下不做任何事。 */
export function installTauriApi(): () => void {
  if (!isTauriRuntime()) return () => undefined
  window.api = createTauriApi()
  return installTauriDragBridge()
}
