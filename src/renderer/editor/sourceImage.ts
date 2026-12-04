/**
 * 源码模式里的 base64 图片：折叠 `(data:…)` 只留 `![名称]`，鼠标悬浮出缩略图。
 *
 * 折叠用的是 CodeMirror 原生 fold，文档本身不变：选中复制拿到的仍是完整的
 * `![名称](data:…)`；点折叠标记或把光标移进折叠处会自动展开，方便直接改地址。
 */

import { codeFolding, foldEffect, foldService, foldState, foldedRanges, unfoldEffect } from '@codemirror/language'
import { StateField, type EditorState, type Extension, type Range, type StateEffect } from '@codemirror/state'
import {
  Decoration,
  EditorView,
  ViewPlugin,
  WidgetType,
  closeHoverTooltips,
  hoverTooltip,
  repositionTooltips,
  type DecorationSet,
  type ViewUpdate
} from '@codemirror/view'
import { findDataImages } from '@shared/markdown/images'

/** 需要折叠的图片区间：括号连同里面的 data URL。 */
interface FoldTarget {
  from: number
  to: number
  url: string
}

/** 收集全文里 base64 图片的折叠区间；普通路径与远程图片不动。 */
function foldTargets(state: EditorState): FoldTarget[] {
  const targets: FoldTarget[] = []
  for (let number = 1; number <= state.doc.lines; number += 1) {
    const line = state.doc.line(number)
    if (!line.text.includes('data:image/')) continue
    for (const match of findDataImages(line.text)) {
      if (match.foldTo <= match.foldFrom) continue
      targets.push({ from: line.from + match.foldFrom, to: line.from + match.foldTo, url: match.url })
    }
  }
  return targets
}

/** 用长度 + 哈希给 URL 做键，避免把几 MB 的 base64 一直留在内存里。 */
function urlKey(url: string): string {
  let hash = 5381
  for (let index = 0; index < url.length; index += 1) {
    hash = ((hash << 5) + hash + url.charCodeAt(index)) | 0
  }
  return `${url.length}:${hash}`
}

/** 把所有还没折叠的 base64 图片折起来；用户主动展开过的、光标正在编辑的跳过。 */
function foldDataImages(view: EditorView, ignore: Set<string>): void {
  // 已经切回实时渲染时 foldState 不在了，直接放弃
  if (!view.state.field(foldState, false)) return
  const state = view.state
  const folded = foldedRanges(state)
  const effects: Array<StateEffect<{ from: number; to: number }>> = []
  for (const target of foldTargets(state)) {
    if (ignore.has(urlKey(target.url))) continue
    let exists = false
    folded.between(target.from, target.to, () => {
      exists = true
    })
    if (exists) continue
    // 光标落在待折叠区间里时不折，否则光标会被藏进折叠标记
    if (state.selection.ranges.some((range) => range.head > target.from && range.head < target.to)) {
      continue
    }
    effects.push(foldEffect.of({ from: target.from, to: target.to }))
  }
  if (effects.length) view.dispatch({ effects })
}

/**
 * 展开状态下行首的「收起」按钮。
 * base64 展开后会铺满好几屏，光靠 Ctrl+Shift+[ 太隐蔽，这里给一个看得见的入口。
 */
class CollapseButton extends WidgetType {
  constructor(private readonly targets: readonly FoldTarget[]) {
    super()
  }

  override eq(other: CollapseButton): boolean {
    return (
      other.targets.length === this.targets.length &&
      this.targets.every(
        (target, index) =>
          target.from === other.targets[index].from && target.to === other.targets[index].to
      )
    )
  }

  override toDOM(view: EditorView): HTMLElement {
    const button = document.createElement('span')
    button.className = 'cm-image-collapse'
    button.setAttribute('role', 'button')
    button.setAttribute('aria-label', '收起图片源码')
    button.title = '收起图片源码（Ctrl+Shift+[）'
    button.textContent = '收起'
    // 别让编辑器把这次点击当成一次光标定位
    button.addEventListener('mousedown', (event) => {
      event.preventDefault()
      event.stopPropagation()
    })
    button.addEventListener('click', (event) => {
      event.preventDefault()
      event.stopPropagation()
      const last = this.targets[this.targets.length - 1]
      view.dispatch({
        effects: this.targets.map((target) => foldEffect.of({ from: target.from, to: target.to })),
        // 折叠后光标若留在被藏起来的区间里，下一次选区变动会把折叠清掉
        selection: { anchor: last.to },
        userEvent: 'fold'
      })
    })
    return button
  }
}

/** 给每一行「已展开」的 base64 图片挂一个收起按钮；折叠着的行有 `…`，不需要按钮。 */
function collapseDecorations(state: EditorState): DecorationSet {
  const folded = foldedRanges(state)
  const byLine = new Map<number, FoldTarget[]>()
  for (const target of foldTargets(state)) {
    let hidden = false
    folded.between(target.from, target.to, (from, to) => {
      if (from <= target.from && to >= target.to) hidden = true
    })
    if (hidden) continue
    const lineFrom = state.doc.lineAt(target.from).from
    const list = byLine.get(lineFrom)
    if (list) list.push(target)
    else byLine.set(lineFrom, [target])
  }
  const decorations: Range<Decoration>[] = []
  for (const [lineFrom, targets] of byLine) {
    decorations.push(
      Decoration.widget({ widget: new CollapseButton(targets), side: -1 }).range(lineFrom)
    )
  }
  return Decoration.set(decorations, true)
}

const collapseButtons = StateField.define<DecorationSet>({
  create: (state) => collapseDecorations(state),
  update(value, transaction) {
    if (
      transaction.docChanged ||
      transaction.effects.some((effect) => effect.is(foldEffect) || effect.is(unfoldEffect))
    ) {
      return collapseDecorations(transaction.state)
    }
    // 选区移进折叠区间时 CodeMirror 会自动展开，按钮要跟着回来
    if (transaction.selection !== undefined) {
      const head = transaction.selection.main.head
      let touched = false
      foldedRanges(transaction.startState).between(head, head, (from, to) => {
        if (from < head && to > head) touched = true
      })
      if (touched) return collapseDecorations(transaction.state)
    }
    return value
  },
  provide: (field) => EditorView.decorations.from(field)
})

/** 这次改动是否插入了新的 base64 图片（粘贴图片时立即折叠）。 */
function insertedImage(update: ViewUpdate): boolean {
  let found = false
  update.changes.iterChangedRanges((_fromA, _toA, fromB, toB) => {
    if (found || toB - fromB < 12) return
    if (update.state.sliceDoc(fromB, toB).includes('data:image/')) found = true
  })
  return found
}

/**
 * 源码模式下的图片折叠器。
 * 构造时（进入源码/分屏、切文稿）折一次；之后只处理新粘贴进来的图片，
 * 不反复折叠用户已经展开的区间。
 */
class SourceImageFolder {
  private readonly ignore = new Set<string>()
  private timer = 0

  constructor(private readonly view: EditorView) {
    this.schedule()
  }

  update(update: ViewUpdate): void {
    for (const transaction of update.transactions) {
      for (const effect of transaction.effects) {
        if (!effect.is(unfoldEffect)) continue
        const { from, to } = effect.value as { from: number; to: number }
        const url = transaction.startState.doc.sliceString(from + 1, Math.max(from + 1, to - 1))
        if (/^data:image\//i.test(url)) this.ignore.add(urlKey(url))
      }
    }
    if (update.docChanged && insertedImage(update)) this.schedule()
  }

  destroy(): void {
    window.clearTimeout(this.timer)
  }

  /** 视图刚建好/刚变过文档时先等一拍，再派发折叠事务 */
  private schedule(): void {
    window.clearTimeout(this.timer)
    this.timer = window.setTimeout(() => {
      if (this.view.dom.isConnected) foldDataImages(this.view, this.ignore)
    }, 0)
  }
}

/** 悬浮折叠标记或源码里的图片语法时，浮出缩略图；点缩略图打开放大预览。 */
const imageHover = hoverTooltip(
  (view, pos) => {
    const line = view.state.doc.lineAt(pos)
    if (!line.text.includes('data:image/')) return null
    const offset = pos - line.from
    const hit = findDataImages(line.text).find((item) => offset >= item.from && offset <= item.to)
    if (!hit) return null
    return {
      pos: line.from + hit.from,
      end: line.from + hit.to,
      above: true,
      create: () => {
        const dom = document.createElement('div')
        dom.className = 'cm-image-hover'
        dom.title = '点击放大'
        const image = document.createElement('img')
        image.src = hit.url
        image.alt = hit.alt
        // 图片解码完成前量不到真实高度，卡片会按占位高度定位、压到正文上；
        // 加载完让 CodeMirror 重新测量一次，卡片才会端正地停在这一行上方。
        image.addEventListener('load', () => repositionTooltips(view))
        image.addEventListener('error', () => repositionTooltips(view))
        dom.append(image)
        const label = document.createElement('span')
        label.textContent = hit.alt || '图片预览'
        dom.append(label)
        dom.addEventListener('click', (event) => {
          event.preventDefault()
          event.stopPropagation()
          // 先收起悬浮卡片，再交给宿主弹出放大预览，避免卡片压在遮罩上层
          view.dispatch({ effects: closeHoverTooltips })
          view.dom.dispatchEvent(
            new CustomEvent('moye-image-preview', {
              bubbles: true,
              detail: { src: hit.url, alt: hit.alt }
            })
          )
        })
        return { dom }
      }
    }
  },
  { hoverTime: 220 }
)

/** 源码模式的图片增强：折叠 base64 与悬浮预览。 */
export function sourceImageExtension(): Extension {
  return [
    codeFolding({ placeholderText: '…' }),
    // 让 Ctrl+Shift+[ 之类的折叠命令也能认出 base64 图片，展开后可以再折回去
    foldService.of((state, lineStart) => {
      const line = state.doc.lineAt(lineStart)
      const [hit] = findDataImages(line.text)
      return hit ? { from: line.from + hit.foldFrom, to: line.from + hit.foldTo } : null
    }),
    imageHover,
    collapseButtons,
    ViewPlugin.fromClass(SourceImageFolder)
  ]
}
