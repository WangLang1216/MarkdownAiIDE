/**
 * 工作区 Store：管理工作目录与活动目录。
 * 文件面板已移除，这里只保留工作目录归属与另存默认位置需要的状态。
 */

import { computed, ref, watch } from 'vue'
import { defineStore } from 'pinia'
import type { WorkspaceInfo, WorkspaceRootTree } from '@shared/types'
import { useDocumentsStore } from './documents'

/** 维护工作目录列表、当前活动目录及其与文稿的联动。 */
export const useWorkspaceStore = defineStore('workspace', () => {
  const roots = ref<WorkspaceRootTree[]>([])
  const activeId = ref<string | null>(null)
  const loading = ref(false)
  const error = ref<string | null>(null)

  /** 当前活动目录；没有任何目录时为 null */
  const info = computed<WorkspaceInfo | null>(() => {
    const active = roots.value.find((entry) => entry.workspace.workspaceId === activeId.value)
    return active?.workspace ?? roots.value[0]?.workspace ?? null
  })

  async function load(): Promise<void> {
    loading.value = true
    error.value = null
    try {
      const result = await window.api.workspace.tree()
      if (!result) {
        roots.value = []
        activeId.value = null
        return
      }
      roots.value = result.roots
      // 当前文稿所在的目录优先成为活动目录，避免重启后 AI 与新建操作作用在别的目录上
      const docRoot = useDocumentsStore().activeTab?.snapshot.workspaceId ?? null
      const preferred =
        docRoot && result.roots.some((entry) => entry.workspace.workspaceId === docRoot)
          ? docRoot
          : result.activeId
      activeId.value = preferred
      if (preferred && preferred !== result.activeId) void setActiveRoot(preferred)
    } catch (err) {
      error.value = (err as Error).message
    } finally {
      loading.value = false
    }
  }

  /** 打开工作区选择器，替换当前工作目录 */
  async function openDialog(): Promise<void> {
    const next = await window.api.workspace.openDialog()
    if (!next) return
    await load()
  }

  /** 设为当前工作目录（新建文稿、AI 与另存默认位置作用在它上面） */
  async function setActiveRoot(workspaceId: string): Promise<void> {
    if (activeId.value === workspaceId) return
    const active = await window.api.workspace.activateRoot(workspaceId)
    if (active) activeId.value = active.workspaceId
  }

  /**
   * 切换文稿后把工作区切到它所属的工作目录。
   * 工作区之外的文稿不属于任何已登记的目录，这里不做切换。
   */
  async function revealDocument(workspaceId: string | null, _relativePath: string | null): Promise<void> {
    if (!workspaceId) return
    if (!roots.value.some((entry) => entry.workspace.workspaceId === workspaceId)) return
    await setActiveRoot(workspaceId)
  }

  // 当前文稿所属的目录自动成为活动目录，避免新建文稿/AI 作用在另一个目录上
  watch(
    () => useDocumentsStore().activeTab?.snapshot.workspaceId ?? null,
    (workspaceId) => {
      if (!workspaceId || workspaceId === activeId.value) return
      void setActiveRoot(workspaceId)
    }
  )

  return {
    roots,
    activeId,
    info,
    loading,
    error,
    load,
    openDialog,
    setActiveRoot,
    revealDocument
  }
})
