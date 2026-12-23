/**
 * 跨组件复用的文档动作：新建、打开、保存、关闭标签、锁定页面。
 */

import { useDocumentsStore, type TabState } from '../stores/documents'
import { useUiStore } from '../stores/ui'
import { useWorkspaceStore } from '../stores/workspace'
import { selectTabsToClose, type TabCloseScope } from '@shared/tabClose'
import { editorApi } from './editorApi'

/** 切换页面锁定，并说明锁定后的行为，避免误以为编辑器失灵。 */
export function togglePageLock(): boolean {
  const ui = useUiStore()
  const documents = useDocumentsStore()
  const locked = ui.toggleLock()
  // 手动解锁只读文稿后清除标签上的只读标记，切换标签回来仍可继续编辑
  if (!locked) {
    const tab = documents.activeTab
    if (tab?.readOnly) documents.setReadOnly(tab.snapshot.documentId, false)
  }
  ui.toast(
    locked ? '页面已锁定：只读，点击内容不会再回到源码' : '已解锁，可以继续编辑',
    locked ? 'info' : 'success',
    2200
  )
  return locked
}

/** 新建空白文稿并将返回的快照打开为标签。 */
export async function newDocument(): Promise<void> {
  const documents = useDocumentsStore()
  try {
    await documents.newUntitled()
  } catch (error) {
    useUiStore().toast((error as Error).message || '新建失败', 'error')
  }
}

/** 通过系统选择器打开 Markdown 文稿并更新标签。 */
export async function openDocument(): Promise<void> {
  const documents = useDocumentsStore()
  const ui = useUiStore()
  try {
    await documents.openDialog()
  } catch (error) {
    ui.toast((error as Error).message || '打开失败', 'error')
  }
}

/** 调用桌面工作区选择流程并刷新文件侧栏。 */
export async function openWorkspace(): Promise<void> {
  const workspace = useWorkspaceStore()
  const ui = useUiStore()
  try {
    await workspace.openDialog()
  } catch (error) {
    ui.toast((error as Error).message || '打开工作区失败', 'error')
  }
}

/** 保存当前标签的编辑缓冲区，并向用户反馈结果。 */
export async function saveActive(): Promise<void> {
  const documents = useDocumentsStore()
  const ui = useUiStore()
  const tab = documents.activeTab
  if (!tab) return
  try {
    await documents.save(tab.snapshot.documentId)
  } catch (error) {
    ui.toast((error as Error).message || '保存失败', 'error')
  }
}

/** 对当前标签发起另存为流程并处理返回状态。 */
export async function saveAsActive(): Promise<void> {
  const documents = useDocumentsStore()
  const ui = useUiStore()
  const tab = documents.activeTab
  if (!tab) return
  try {
    await documents.saveAs(tab.snapshot.documentId)
    if (documents.activeTab && documents.activeTab.snapshot.relativePath) {
      await useWorkspaceStore().load()
    }
  } catch (error) {
    ui.toast((error as Error).message || '另存为失败', 'error')
  }
}

/** 把本地图片文件读成可直接写进 Markdown 的 data URL。 */
export function imageFileToDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => resolve(String(reader.result))
    reader.onerror = () => reject(reader.error ?? new Error('读取图片失败'))
    reader.readAsDataURL(file)
  })
}

/**
 * 把图片写入系统剪贴板，供编辑区与预览的「复制图片」共用。
 * 返回是否成功：剪切要先复制成功再删源码，避免图片既没进剪贴板又从正文消失。
 */
export async function copyImageToClipboard(src: string): Promise<boolean> {
  const ui = useUiStore()
  if (!src) {
    ui.toast('没有可复制的图片', 'warning')
    return false
  }
  try {
    await window.api.app.writeClipboardImage(src)
    ui.toast('图片已复制到剪贴板', 'success', 1800)
    return true
  } catch (error) {
    ui.toast((error as Error).message || '复制图片失败', 'error')
    return false
  }
}

/** 元素面板「图片」：未保存文稿先内嵌 base64，已保存文稿复制到资源目录后插入相对路径 */
export async function insertImageElement(): Promise<void> {
  const documents = useDocumentsStore()
  const ui = useUiStore()
  const tab = documents.activeTab
  if (!tab) {
    ui.toast('先打开一个文稿，再插入图片', 'warning')
    return
  }
  if (ui.locked) {
    ui.toast('文稿已锁定，解锁后再插入图片', 'warning')
    return
  }
  try {
    const editor = editorApi.current
    const selection = editor?.getSelection()
    const selected = selection ? editor?.getText().slice(selection.from, selection.to).trim() : ''
    if (!tab.snapshot.existsOnDisk) {
      // 草稿还没落盘，资源目录无从确定：先内嵌，保存时再换成相对路径。
      const inline = await window.api.documents.pickImageData()
      if (!inline) return
      if (documents.activeId !== tab.snapshot.documentId || editor !== editorApi.current) return
      // 方括号必须去掉而不是转义：保存时要靠纯函数识别并重写内联图片语法。
      const alt = selected
        ? selected.replace(/\s+/g, ' ').replace(/\[|\]/g, ' ')
        : inline.name.replace(/\.[^.]+$/, '').replace(/\[|\]/g, ' ')
      editor?.insertText(`\n![${alt}](${inline.dataUrl})\n`)
      ui.toast('图片已内嵌到文稿，保存后会写成相对路径', 'info')
      return
    }
    const picked = await window.api.documents.pickImage(tab.snapshot.documentId)
    if (!picked) return
    if (documents.activeId !== tab.snapshot.documentId || editor !== editorApi.current) return
    const alt = selected ? selected.replace(/\s+/g, ' ').replace(/[\\[\]]/g, (character) => '\\' + character) : picked.alt
    editor?.insertText(`\n![${alt}](./${picked.relativePath})\n`)
    await useWorkspaceStore().load()
    ui.toast('图片已复制到资源目录并插入文稿', 'success')
  } catch (error) {
    ui.toast((error as Error).message || '插入图片失败', 'error')
  }
}

/** 按未保存状态先呈现关闭确认，再关闭标签和文稿会话。 */
export async function closeTabWithConfirm(tab: TabState): Promise<void> {
  const documents = useDocumentsStore()
  const ui = useUiStore()
  if (!tab.snapshot.dirty) {
    await documents.close(tab.snapshot.documentId)
    return
  }
  const save = await ui.askConfirm({
    title: '关闭未保存的文稿',
    message: `《${tab.snapshot.title}》有未保存的修改。是否先保存再关闭？`,
    confirmText: '保存并关闭'
  })
  if (save) {
    const ok = await documents.save(tab.snapshot.documentId)
    if (!ok) {
      ui.toast('保存未完成，标签已保留', 'warning')
      return
    }
    await documents.close(tab.snapshot.documentId, true)
    return
  }
  const discard = await ui.askConfirm({
    title: '放弃修改',
    message: '未保存的内容会保留在恢复区，下次启动可恢复。确定关闭？',
    confirmText: '放弃并关闭',
    danger: true
  })
  if (!discard) return
  await documents.close(tab.snapshot.documentId, true)
}

/** 批量关闭进行中时忽略重复触发，避免两轮另存提示交叉弹到一起 */
let closingTabs = false

/**
 * 标签右键批量关闭：
 * - 已存在于磁盘的文件自动保存后关闭（未修改的直接关闭）；
 * - 尚未落盘的文件依次切为当前标签、把工作区切到它所属目录，
 *   再逐个弹窗询问是否另存；选择不另存则关闭并保留恢复草稿。
 * 某份文稿保存失败或取消另存时保留它的标签，继续处理其余标签。
 */
export async function closeTabsByScope(scope: TabCloseScope, anchorId: string): Promise<void> {
  const documents = useDocumentsStore()
  const workspace = useWorkspaceStore()
  const ui = useUiStore()
  if (closingTabs) return
  const targets = selectTabsToClose(documents.tabs, anchorId, scope)
  if (!targets.length) return
  closingTabs = true
  let closed = 0
  try {
    for (const target of targets) {
      const documentId = target.snapshot.documentId
      // 前面的保存与关闭可能已改变标签列表，每一步都以当前列表为准
      const tab = documents.tabs.find((item) => item.snapshot.documentId === documentId)
      if (!tab) continue
      try {
        if (tab.snapshot.existsOnDisk) {
          if (tab.snapshot.dirty) {
            const saved = await documents.save(documentId, true)
            if (!saved) {
              ui.toast(`《${tab.snapshot.title}》未能保存，标签已保留`, 'warning', 3200)
              continue
            }
          }
          if (await documents.close(documentId)) closed += 1
          continue
        }

        // 未落盘文件：先把标签激活、工作区切到它所属目录，
        // 这样弹窗背后能看到当前处理的是哪份文稿，另存对话框也默认落在对应工作目录
        documents.setActive(documentId)
        await focusTabWorkspace(tab)
        const saveAs = await ui.askConfirm({
          title: '另存未保存的文稿',
          message: `《${tab.snapshot.title}》尚未保存到文件，是否先另存为再关闭？`,
          confirmText: '另存为',
          cancelText: '不另存'
        })
        if (saveAs) {
          const saved = await documents.saveAs(documentId)
          if (!saved) {
            // 取消系统保存框或保存失败：保留这份文稿，继续处理后面的标签
            if (tab.saveState !== 'failed') {
              ui.toast(`《${tab.snapshot.title}》未另存，标签已保留`, 'info', 2400)
            }
            continue
          }
          // 另存后文件可能落在某个工作目录里：刷新工作区信息并定位到它
          if (tab.snapshot.relativePath) await workspace.load()
          await documents.close(documentId, true)
          closed += 1
          continue
        }

        // 选择不另存：先把编辑器最新内容同步给主进程，恢复草稿才不会缺最后一段输入
        await flushBeforeDiscardClose(documentId)
        await documents.close(documentId, true)
        closed += 1
      } catch (error) {
        ui.toast((error as Error).message || `关闭《${tab.snapshot.title}》失败`, 'error')
      }
    }
    if (scope !== 'all') {
      // 处理完回到右键点击的标签（仍在时），并让工作区跟着它
      documents.setActive(anchorId)
      const anchor = documents.tabs.find((tab) => tab.snapshot.documentId === anchorId)
      if (anchor) await focusTabWorkspace(anchor)
    }
    if (closed > 0) ui.toast(`已关闭 ${closed} 个标签`, 'success', 1800)
  } finally {
    closingTabs = false
  }
}

/** 把当前工作区切到标签所属目录，并在文件树里展开到该文件 */
async function focusTabWorkspace(tab: TabState): Promise<void> {
  await useWorkspaceStore().revealDocument(tab.snapshot.workspaceId, tab.snapshot.relativePath)
}

/** 关闭前同步一次文本缓冲，失败不阻断关闭（主进程仍会保留已有恢复草稿） */
async function flushBeforeDiscardClose(documentId: string): Promise<void> {
  try {
    await useDocumentsStore().flush(documentId)
  } catch {
    // 同步失败时按现有缓冲关闭，避免卡住整轮关闭流程
  }
}
