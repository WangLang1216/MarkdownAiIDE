/**
 * 工作区 Store：多个工作目录的文件树、展开状态、检索与文件操作。
 * 目录之间互不挂载：每个根目录各自独立展示，文件操作按 workspaceId 定位。
 */

import { computed, ref, watch } from 'vue'
import { defineStore } from 'pinia'
import type {
  FileNode,
  WorkspaceInfo,
  WorkspaceRootTree,
  WorkspaceSearchHit,
  WorkspaceTree
} from '@shared/types'
import { buildRecentItems, type RecentItem } from '@shared/recent'
import { useUiStore } from './ui'
import { useDocumentsStore } from './documents'

/** 表示展开工作区目录后供文件侧栏逐行渲染的带层级节点。 */
export interface FlatNode {
  /** 用于界面或列表显示的名称。 */
  name: string
  /** 相对于所属工作目录根目录的路径；根目录行为空串。 */
  relativePath: string
  /** 用于分派该记录的类别标记。 */
  kind: 'root' | 'file' | 'directory'
  /** 文件的扩展名；目录可不提供。 */
  ext?: string
  /** 关联内容占用的大小，单位为字节。 */
  size?: number
  /** 节点在目录树展开后使用的缩进层级。 */
  depth: number
  /** 所属工作目录的标识。 */
  workspaceId: string
  /** 所属工作目录的绝对根路径，用于拼接待打开文件的绝对路径。 */
  rootPath: string
}

const TEXT_EXT = new Set(['md', 'markdown', 'mdx', 'txt'])
const FILE_SCOPE_KEY = 'moye.fileScope'

/** 文件侧栏的两种视图：按最近编辑排列，或浏览完整目录树。 */
export type FileScope = 'recent' | 'tree'

/** 拼接目录展开状态的键：同一相对路径在不同目录下互不影响 */
function stateKey(workspaceId: string, relativePath: string): string {
  return `${workspaceId}::${relativePath}`
}

/** 维护当前工作区和文件树、目录展开状态及搜索结果。 */
export const useWorkspaceStore = defineStore('workspace', () => {
  const roots = ref<WorkspaceRootTree[]>([])
  const activeId = ref<string | null>(null)
  const expanded = ref<Set<string>>(new Set(readExpanded()))
  /** 会话内折叠的根目录；默认全部展开，不写入本地存储 */
  const collapsedRoots = ref<Set<string>>(new Set())
  const filter = ref('')
  const fileScope = ref<FileScope>(readFileScope())
  const searchQuery = ref('')
  const searchResults = ref<WorkspaceSearchHit[]>([])
  const loading = ref(false)
  const error = ref<string | null>(null)

  /** 当前活动目录；没有任何目录时为 null */
  const info = computed<WorkspaceInfo | null>(() => {
    const active = roots.value.find((entry) => entry.workspace.workspaceId === activeId.value)
    return active?.workspace ?? roots.value[0]?.workspace ?? null
  })
  const tree = computed<WorkspaceTree | null>(() => {
    const active = roots.value.find((entry) => entry.workspace.workspaceId === activeId.value)
    return active?.tree ?? roots.value[0]?.tree ?? null
  })
  const rootNodes = computed<FileNode[]>(() => tree.value?.root.children ?? [])

  const activeRelativePath = computed(() => {
    const documents = useDocumentsStore()
    const snapshot = documents.activeTab?.snapshot
    if (!snapshot?.relativePath || !snapshot.workspaceId) return null
    return { workspaceId: snapshot.workspaceId, relativePath: snapshot.relativePath }
  })

  /** 侧栏展示：每个工作目录一组，目录按展开状态展开，文件按关键词过滤 */
  const visibleRows = computed<FlatNode[]>(() => {
    const keyword = filter.value.trim().toLowerCase()
    const rows: FlatNode[] = []
    const walk = (nodes: FileNode[], depth: number, root: WorkspaceInfo): void => {
      for (const node of nodes) {
        const matches =
          !keyword ||
          node.name.toLowerCase().includes(keyword) ||
          node.relativePath.toLowerCase().includes(keyword)
        if (node.kind === 'directory') {
          const key = stateKey(root.workspaceId, node.relativePath)
          if (!keyword) {
            rows.push({
              name: node.name,
              relativePath: node.relativePath,
              kind: 'directory',
              depth,
              workspaceId: root.workspaceId,
              rootPath: root.rootPath
            })
          }
          const shouldExpand = expanded.value.has(key) || Boolean(keyword)
          if (shouldExpand && node.children?.length) walk(node.children, keyword ? depth : depth + 1, root)
          continue
        }
        if (!matches) continue
        rows.push({
          name: node.name,
          relativePath: node.relativePath,
          kind: 'file',
          ext: node.ext,
          size: node.size,
          depth,
          workspaceId: root.workspaceId,
          rootPath: root.rootPath
        })
      }
    }
    for (const entry of roots.value) {
      const root = entry.workspace
      if (!keyword) {
        rows.push({
          name: root.name,
          relativePath: '',
          kind: 'root',
          depth: 0,
          workspaceId: root.workspaceId,
          rootPath: root.rootPath
        })
        if (collapsedRoots.value.has(root.workspaceId)) continue
        walk(entry.tree.root.children ?? [], 1, root)
      } else {
        walk(entry.tree.root.children ?? [], 0, root)
      }
    }
    return rows
  })

  const markdownFiles = computed(() => {
    const files: FileNode[] = []
    const walk = (nodes: FileNode[]): void => {
      for (const node of nodes) {
        if (node.kind === 'directory') walk(node.children ?? [])
        else if (TEXT_EXT.has(node.ext ?? '')) files.push(node)
      }
    }
    walk(rootNodes.value)
    return files
  })

  /** 「最近」列表：工作区文稿按最近编辑排序，并合入关闭后未保存的草稿 */
  const recentItems = computed<RecentItem[]>(() => {
    const documents = useDocumentsStore()
    const editedAtByPath = new Map<string, number>()
    for (const tab of documents.tabs) {
      const path = tab.snapshot.relativePath
      if (!path || tab.snapshot.workspaceId !== info.value?.workspaceId) continue
      if (!tab.lastEditedAt) continue
      editedAtByPath.set(path, Math.max(editedAtByPath.get(path) ?? 0, tab.lastEditedAt))
    }
    return buildRecentItems({
      files: markdownFiles.value,
      drafts: documents.recoveries,
      editedAtByPath,
      now: Date.now()
    })
  })

  /** 切换文件侧栏视图并记住选择。 */
  function setFileScope(scope: FileScope): void {
    if (fileScope.value === scope) return
    fileScope.value = scope
    try {
      window.localStorage.setItem(FILE_SCOPE_KEY, scope)
    } catch {
      // 隐私模式或磁盘配额受限时忽略，仅本次会话生效
    }
  }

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
      const active = activeRelativePath.value
      if (active) expandTo(active.workspaceId, active.relativePath)
      // 首次进入且没有任何展开记录时，展开每个目录的第一层文件夹
      if (expanded.value.size === 0) {
        for (const entry of result.roots) {
          for (const node of entry.tree.root.children ?? []) {
            if (node.kind === 'directory') {
              expanded.value.add(stateKey(entry.workspace.workspaceId, node.relativePath))
            }
          }
        }
      }
    } catch (err) {
      error.value = (err as Error).message
    } finally {
      loading.value = false
    }
  }

  /** 切换工作区：替换全部已显示目录 */
  async function openDialog(): Promise<void> {
    const next = await window.api.workspace.openDialog()
    if (!next) return
    expanded.value = new Set()
    collapsedRoots.value = new Set()
    await load()
    useUiStore().setLeftTab('files')
  }

  async function openRecent(path: string): Promise<void> {
    const next = await window.api.workspace.openPath(path)
    if (!next) return
    expanded.value = new Set()
    collapsedRoots.value = new Set()
    await load()
    useUiStore().setLeftTab('files')
  }

  /** 追加一个工作目录（拖动外部文件夹或选择目录） */
  async function addRoot(path: string): Promise<void> {
    const info = await window.api.workspace.addRoot(path)
    await load()
    useUiStore().setLeftTab('files')
    useUiStore().toast(`已添加工作目录「${info.name}」`, 'success')
  }

  async function addRootDialog(): Promise<void> {
    const added = await window.api.workspace.addDialog()
    if (!added) return
    await load()
    useUiStore().setLeftTab('files')
    useUiStore().toast(`已添加工作目录「${added.name}」`, 'success')
  }

  /** 移除一个工作目录：只取消显示，磁盘文件不受影响 */
  async function removeRoot(workspaceId: string): Promise<void> {
    await window.api.workspace.removeRoot(workspaceId)
    collapsedRoots.value.delete(workspaceId)
    await load()
  }

  /** 设为当前工作目录（新建文稿、搜索与 AI 默认作用在它上面） */
  async function setActiveRoot(workspaceId: string): Promise<void> {
    if (activeId.value === workspaceId) return
    const active = await window.api.workspace.activateRoot(workspaceId)
    if (active) activeId.value = active.workspaceId
  }

  /**
   * 外部打开（双击文件、第二实例）后在侧栏定位文稿：
   * 切到它所属的工作目录，并把目录逐级展开到该文件。
   * 工作区之外的文稿不会出现在树里，这里只负责已登记目录内的文件。
   */
  function revealDocument(workspaceId: string | null, relativePath: string | null): void {
    if (!workspaceId || !relativePath) return
    if (!roots.value.some((entry) => entry.workspace.workspaceId === workspaceId)) return
    void setActiveRoot(workspaceId)
    expandTo(workspaceId, relativePath)
  }

  /** 折叠/展开某个工作目录的整棵树 */
  function toggleRoot(workspaceId: string): void {
    const next = new Set(collapsedRoots.value)
    if (next.has(workspaceId)) next.delete(workspaceId)
    else next.add(workspaceId)
    collapsedRoots.value = next
  }

  function expandRoot(workspaceId: string): void {
    if (!collapsedRoots.value.has(workspaceId)) return
    const next = new Set(collapsedRoots.value)
    next.delete(workspaceId)
    collapsedRoots.value = next
  }

  function toggle(workspaceId: string, relativePath: string): void {
    const key = stateKey(workspaceId, relativePath)
    const next = new Set(expanded.value)
    if (next.has(key)) next.delete(key)
    else next.add(key)
    expanded.value = next
    persistExpanded(next)
  }

  /** 读取某个目录是否展开 */
  function isExpanded(workspaceId: string, relativePath: string): boolean {
    return expanded.value.has(stateKey(workspaceId, relativePath))
  }

  function expandTo(workspaceId: string, relativePath: string): void {
    const parts = relativePath.split('/')
    parts.pop()
    const next = new Set(expanded.value)
    let current = ''
    for (const part of parts) {
      current = current ? `${current}/${part}` : part
      next.add(stateKey(workspaceId, current))
    }
    expanded.value = next
    persistExpanded(next)
    expandRoot(workspaceId)
  }

  function dirname(relativePath: string): string {
    const index = relativePath.lastIndexOf('/')
    return index === -1 ? '' : relativePath.slice(0, index)
  }

  function joinPath(parent: string, name: string): string {
    return parent ? `${parent}/${name}` : name
  }

  /** 目录的绝对根路径，用于把相对路径交给文档服务打开 */
  function absolutePath(workspaceId: string, relativePath: string): string {
    const root = roots.value.find((entry) => entry.workspace.workspaceId === workspaceId)?.workspace
    if (!root) throw new Error('工作目录已移除')
    return `${root.rootPath.replace(/[\\/]+$/, '')}/${relativePath}`
  }

  async function openFile(workspaceId: string, relativePath: string): Promise<void> {
    const documents = useDocumentsStore()
    if (activeId.value !== workspaceId) await setActiveRoot(workspaceId)
    await documents.openPath(absolutePath(workspaceId, relativePath))
    expandTo(workspaceId, relativePath)
  }

  async function createFile(workspaceId: string, parent: string, name: string): Promise<void> {
    const trimmed = name.trim()
    if (!trimmed) return
    const relativePath = joinPath(
      parent,
      trimmed.endsWith('.md') || trimmed.endsWith('.txt') ? trimmed : `${trimmed}.md`
    )
    const result = await window.api.workspace.createFile({
      relativePath,
      workspaceId,
      content: `# ${trimmed.replace(/\.(md|txt)$/, '')}\n\n`,
      open: true
    })
    await load()
    if (result.document) {
      useDocumentsStore().applySnapshot(result.document, 'reload')
    }
    expandTo(workspaceId, relativePath)
    useUiStore().toast(`已创建 ${relativePath}`, 'success')
  }

  async function createFolder(workspaceId: string, parent: string, name: string): Promise<void> {
    const trimmed = name.trim()
    if (!trimmed) return
    const relativePath = joinPath(parent, trimmed)
    await window.api.workspace.createFolder(relativePath, workspaceId)
    expanded.value.add(stateKey(workspaceId, relativePath))
    await load()
    useUiStore().toast(`已创建目录 ${relativePath}`, 'success')
  }

  async function rename(workspaceId: string, relativePath: string, nextName: string): Promise<void> {
    const trimmed = nextName.trim()
    if (!trimmed) return
    const target = joinPath(dirname(relativePath), trimmed)
    if (target === relativePath) return
    const result = await window.api.workspace.rename(relativePath, target, workspaceId)
    await load()
    const documents = useDocumentsStore()
    const tab = documents.tabs.find(
      (item) =>
        item.snapshot.relativePath === relativePath && item.snapshot.workspaceId === workspaceId
    )
    if (tab)
      documents.updateTabMeta(tab.snapshot.documentId, {
        relativePath: result.relativePath ?? target,
        title: trimmed
      })
    useUiStore().toast('已重命名', 'success')
  }

  async function remove(workspaceId: string, relativePath: string): Promise<void> {
    await window.api.workspace.remove(relativePath, workspaceId)
    await load()
    useUiStore().toast('已移入回收站或应用恢复区', 'success')
  }

  /** 拖入目标目录：移动完成后刷新文件树，并同步已打开文稿的相对路径 */
  async function move(workspaceId: string, relativePath: string, targetDir: string): Promise<void> {
    const result = await window.api.workspace.move(relativePath, targetDir, workspaceId)
    const nextPath = result.relativePath ?? relativePath
    await load()
    if (nextPath === relativePath) return
    const documents = useDocumentsStore()
    for (const tab of documents.tabs) {
      const current = tab.snapshot.relativePath
      if (!current || tab.snapshot.workspaceId !== workspaceId) continue
      if (current !== relativePath && !current.startsWith(`${relativePath}/`)) continue
      documents.updateTabMeta(tab.snapshot.documentId, {
        relativePath: `${nextPath}${current.slice(relativePath.length)}`
      })
    }
    expandTo(workspaceId, nextPath)
    useUiStore().toast(`已移动到 ${targetDir || '根目录'}`, 'success')
  }

  async function reveal(workspaceId: string, relativePath: string): Promise<void> {
    await window.api.workspace.reveal(relativePath, workspaceId)
  }

  /** 用系统文件管理器打开目录；空串表示该工作目录的根目录 */
  async function openFolder(workspaceId: string, relativePath: string): Promise<void> {
    await window.api.workspace.openFolder(relativePath, workspaceId)
  }

  async function search(query: string): Promise<void> {
    searchQuery.value = query
    if (!query.trim()) {
      searchResults.value = []
      return
    }
    // 搜索覆盖全部工作目录，命中项带上所属目录
    searchResults.value = await window.api.workspace.search(query, 40)
  }

  function clearSearch(): void {
    searchQuery.value = ''
    searchResults.value = []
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
    tree,
    rootNodes,
    expanded,
    collapsedRoots,
    filter,
    fileScope,
    searchQuery,
    searchResults,
    loading,
    error,
    visibleRows,
    markdownFiles,
    recentItems,
    activeRelativePath,
    load,
    openDialog,
    openRecent,
    addRoot,
    addRootDialog,
    removeRoot,
    setActiveRoot,
    revealDocument,
    toggleRoot,
    toggle,
    isExpanded,
    expandTo,
    dirname,
    joinPath,
    openFile,
    createFile,
    createFolder,
    rename,
    move,
    remove,
    reveal,
    openFolder,
    search,
    clearSearch,
    setFileScope
  }
})

function readExpanded(): string[] {
  try {
    const raw = localStorage.getItem('moye.expanded')
    return raw ? (JSON.parse(raw) as string[]) : []
  } catch {
    return []
  }
}

/** 读取上次停留的文件视图；默认回到完整目录树。 */
function readFileScope(): FileScope {
  try {
    return localStorage.getItem(FILE_SCOPE_KEY) === 'recent' ? 'recent' : 'tree'
  } catch {
    return 'tree'
  }
}

function persistExpanded(value: Set<string>): void {
  localStorage.setItem('moye.expanded', JSON.stringify([...value]))
}
