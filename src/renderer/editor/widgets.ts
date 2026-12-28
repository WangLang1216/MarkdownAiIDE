/**
 * 实时渲染的富内容 Widget：图片、表格、代码块、Mermaid、公式、任务复选框与分隔线。
 * Widget 只在光标离开对应块时出现，点击可回到源码编辑。
 */

import { EditorSelection } from '@codemirror/state'
import { EditorView, WidgetType } from '@codemirror/view'
import katex from 'katex'
import { serializeTable, type TableAlign } from '@shared/markdown/table'
import { resolveImageSrc, renderInlineMarkdown, renderMermaidToSvg } from '../lib/markdown'
import { highlightCode } from '../lib/highlight'

function spacedBlock(content: HTMLElement): HTMLElement {
  const block = document.createElement('div')
  block.className = 'cm-widget-spaced-block'
  block.append(content)
  return block
}

interface ImageSpec {
  documentId: string | null
  raw: string
  alt: string
  block: boolean
  loadRemote: boolean
  /** 图片语法在文稿中的起止位置；右键菜单的「复制/剪切图片」按它定位与删除 */
  sourceFrom: number
  sourceTo: number
  /** 说明文字（alt）在文稿中的起止位置；点说明就地改名时按它回写 */
  altFrom: number
  altTo: number
}

/** 用图片节点替代未编辑的图片语法，并提供失效时的回退显示。 */
export class ImageWidget extends WidgetType {
  /** 保存图片地址、替代文本和源码位置，供图片渲染与交互使用。 */
  constructor(readonly spec: ImageSpec) {
    super()
  }

  /** 比较同类装饰实例中影响渲染的数据，供 CodeMirror 判断能否复用 DOM。 */
  override eq(other: WidgetType): boolean {
    if (!(other instanceof ImageWidget)) return false
    const a = this.spec
    const b = other.spec
    return (
      a.raw === b.raw &&
      a.alt === b.alt &&
      a.block === b.block &&
      a.documentId === b.documentId &&
      a.loadRemote === b.loadRemote &&
      a.sourceFrom === b.sourceFrom &&
      a.sourceTo === b.sourceTo &&
      a.altFrom === b.altFrom &&
      a.altTo === b.altTo
    )
  }

  /** 构造当前 Markdown 装饰对应的浏览器节点。 */
  override toDOM(view: EditorView): HTMLElement {
    const wrap = document.createElement(this.spec.block ? 'div' : 'span')
    wrap.className = 'cm-widget-image'
    // 右键菜单据此判断点中的是图片，并拿到可整段删除的源码区间
    wrap.dataset.imageFrom = String(this.spec.sourceFrom)
    wrap.dataset.imageTo = String(this.spec.sourceTo)
    if (this.spec.block) wrap.dataset.imageBlock = '1'
    const resolved = resolveImageSrc(this.spec.raw, {
      documentId: this.spec.documentId,
      loadRemoteImages: this.spec.loadRemote
    })
    if (!resolved) {
      const broken = document.createElement('span')
      broken.className = 'broken'
      broken.textContent = /^https?:\/\//i.test(this.spec.raw)
        ? '远程图片已阻止（可在设置中开启）'
        : '图片路径无法解析'
      wrap.append(broken)
    } else {
      const img = document.createElement('img')
      img.src = resolved
      img.alt = this.spec.alt
      img.tabIndex = 0
      img.title = '放大图片'
      img.loading = 'lazy'
      img.addEventListener('error', () => {
        const broken = document.createElement('span')
        broken.className = 'broken'
        broken.textContent = `图片无法加载：${this.spec.raw}`
        img.replaceWith(broken)
      })
      wrap.append(img)
    }
    // 独立成行的图片始终保留说明位：没有名称时悬停显示「添加图片说明」，点一下就能命名
    if (this.spec.block) wrap.append(this.buildCaption(view))
    return wrap
  }

  /** 说明文字节点：平时是纯文本，点一下换成输入框就地改名。 */
  private buildCaption(view: EditorView): HTMLElement {
    const caption = document.createElement('span')
    caption.className = 'caption'
    if (!this.spec.alt) caption.classList.add('empty')
    caption.textContent = this.spec.alt || '添加图片说明'
    caption.title = '点击修改图片说明'
    // 说明是控件：按下时别让 CodeMirror 把光标挪进图片源码
    caption.addEventListener('mousedown', (event) => {
      if (caption.classList.contains('editing')) return
      event.preventDefault()
      event.stopPropagation()
    })
    caption.addEventListener('click', (event) => {
      event.preventDefault()
      event.stopPropagation()
      this.beginCaptionEdit(view, caption)
    })
    return caption
  }

  /** 把说明文字换成输入框；回车/失焦保存，Esc 放弃。 */
  private beginCaptionEdit(view: EditorView, caption: HTMLElement): void {
    if (caption.classList.contains('editing')) return
    const original = this.spec.alt
    caption.classList.add('editing')
    caption.textContent = ''
    const input = document.createElement('input')
    input.type = 'text'
    input.className = 'caption-input'
    input.value = original
    input.placeholder = '图片说明'
    input.setAttribute('aria-label', '图片说明')
    input.size = Math.max(10, Math.min(36, original.length || 10))
    caption.append(input)
    input.focus()
    input.select()

    let cancelled = false
    const finish = (save: boolean): void => {
      if (!caption.isConnected) return
      caption.classList.remove('editing')
      // 先还原显示；保存会重建 Widget，取消则直接回到原样
      caption.textContent = original || '添加图片说明'
      caption.classList.toggle('empty', !original)
      const next = input.value.replace(/[\r\n]+/g, ' ').replace(/[[\]]/g, ' ').trim()
      if (!save || next === original) return
      view.dispatch({ changes: { from: this.spec.altFrom, to: this.spec.altTo, insert: next } })
    }
    input.addEventListener('keydown', (event) => {
      // 输入框里的按键不要冒泡给 CodeMirror（Ctrl+B 等会变成排版命令）
      event.stopPropagation()
      if (event.key === 'Enter') {
        event.preventDefault()
        input.blur()
      } else if (event.key === 'Escape') {
        event.preventDefault()
        cancelled = true
        input.blur()
      }
    })
    input.addEventListener('blur', () => finish(!cancelled))
  }

  /** 向 CodeMirror 声明是否忽略属于当前装饰的事件。 */
  override ignoreEvent(event: Event): boolean {
    return Boolean((event.target as HTMLElement | null)?.closest?.('.caption'))
  }
}

/** 将 Markdown 分隔线呈现为实际水平线。 */
export class HrWidget extends WidgetType {
  /** 记录水平线语法对应的源码起点。 */
  constructor(
    readonly sourcePos: number,
    readonly locked = false
  ) {
    super()
  }

  /** 比较同类装饰实例中影响渲染的数据，供 CodeMirror 判断能否复用 DOM。 */
  override eq(other: WidgetType): boolean {
    return other instanceof HrWidget && other.sourcePos === this.sourcePos && other.locked === this.locked
  }

  /** 构造当前 Markdown 装饰对应的浏览器节点。 */
  override toDOM(view: EditorView): HTMLElement {
    const wrap = document.createElement('div')
    wrap.className = 'cm-widget-hr'
    wrap.title = '分隔线'
    if (!this.locked) {
      wrap.addEventListener('click', () => {
        view.dispatch({ selection: EditorSelection.cursor(Math.min(this.sourcePos, view.state.doc.length)) })
        view.focus()
      })
    }
    return wrap
  }

  /** 向 CodeMirror 声明是否忽略属于当前装饰的事件。 */
  override ignoreEvent(): boolean {
    return false
  }
}

/** 为表格 Widget 提供表头、数据行、对齐方式和源码区间。 */
export interface TableSpec {
  /** 表格第一行的有序表头单元格。 */
  header: string[]
  /** 表头以外、按原顺序排列的数据行。 */
  rows: string[][]
  /** 与表头列对应的对齐方式。 */
  aligns: TableAlign[]
  /** 表格在编辑缓冲区中的起点。 */
  sourcePos: number
  /** 表格最后一行的终点（不含），用于整段回写。 */
  sourceEnd: number
  /** 页面锁定：只读展示，不进入编辑。 */
  locked?: boolean
}

/** 悬浮加号直径，与样式 .table-insert 的 width/height 保持一致 */
const TABLE_PLUS_SIZE = 20
/** 加号与表格边缘的间距（布局像素） */
const TABLE_PLUS_GAP = 3
/** 鼠标离开后延迟收起加号，留出从表格移到加号上的时间 */
const TABLE_PLUS_HIDE_DELAY = 160

/**
 * 表格 Widget：阅读态渲染成 HTML 表格，点击就地进入类似 Excel 的编辑态。
 *
 * 编辑态用 input 而不是 contenteditable：输入框的 value 不改变 CodeMirror 的文档 DOM，
 * 不会被编辑器的 DOM 观察器当成外部改写而回滚。单元格输入只存在内存里，
 * 点击完成、焦点离开表格或按 Esc 时才整段回写一次 Markdown，一次编辑只占一个撤销步。
 */
export class TableWidget extends WidgetType {
  /** 所有存活表格共享一个 document 指针监听：加号浮在表格外侧，需要跨出 block 跟踪 */
  private static readonly hoverTargets = new Set<TableWidget>()
  private static hoverBound = false

  private static dispatchHover(event: MouseEvent): void {
    TableWidget.hoverTargets.forEach((widget) => widget.onHover(event))
  }

  /** 按下左键（拖选正文或点击别处）时收起加号与高亮线；点加号本身除外 */
  private static dispatchPress(event: MouseEvent): void {
    if (event.button !== 0) return
    const target = event.target instanceof Element ? event.target : null
    if (target?.closest('.table-insert')) return
    TableWidget.hoverTargets.forEach((widget) => widget.hidePlus())
  }

  private header: string[]
  private rows: string[][]
  private aligns: TableAlign[]
  /** 创建时的文档快照：eq 用它判断能否复用 DOM，避免编辑中的改动被重建覆盖 */
  private readonly base: TableSpec
  private wrap: HTMLElement | null = null
  private bar: HTMLElement | null = null
  private tableEl: HTMLTableElement | null = null
  private block: HTMLElement | null = null
  private plus: HTMLButtonElement | null = null
  /** 插入位置高亮线：横线标行、竖线标列 */
  private line: HTMLElement | null = null
  /** 延迟收起的定时器，用于让鼠标从表格移到外侧加号时不断档 */
  private hideTimer: number | null = null
  private view: EditorView | null = null
  private editing = false
  private active = { row: -1, col: 0 }
  /** 悬浮加号当前指向的插入点：列边界或行边界 */
  private hoverInsert: { kind: 'col' | 'row'; index: number } | null = null
  private rebuilding = false
  private detachOutside: (() => void) | null = null

  /** 保存表格的解析结果，供渲染、编辑及定位源码使用。 */
  constructor(readonly spec: TableSpec) {
    super()
    this.header = [...spec.header]
    this.rows = spec.rows.map((row) => [...row])
    this.aligns = [...spec.aligns]
    this.base = {
      ...spec,
      header: [...spec.header],
      rows: spec.rows.map((row) => [...row]),
      aligns: [...spec.aligns]
    }
  }

  /** 比较创建时的文档快照，而不是编辑中的缓冲区，避免输入过程中 DOM 被替换。 */
  override eq(other: WidgetType): boolean {
    if (!(other instanceof TableWidget)) return false
    const a = this.base
    const b = other.spec
    return (
      a.sourcePos === b.sourcePos &&
      a.sourceEnd === b.sourceEnd &&
      a.locked === b.locked &&
      JSON.stringify(a.header) === JSON.stringify(b.header) &&
      JSON.stringify(a.rows) === JSON.stringify(b.rows) &&
      JSON.stringify(a.aligns) === JSON.stringify(b.aligns)
    )
  }

  /** 构造阅读态表格，并挂上进入编辑态所需的工具条与键盘事件。 */
  override toDOM(view: EditorView): HTMLElement {
    const wrap = document.createElement('div')
    wrap.className = 'cm-widget-table'
    wrap.title = this.spec.locked ? '页面已锁定' : '点击编辑表格'
    wrap.dataset.tableFrom = String(this.spec.sourcePos)
    wrap.dataset.tableTo = String(this.spec.sourceEnd)
    const selected = view.state.selection.ranges.some(
      (range) =>
        range.from !== range.to &&
        range.from <= this.spec.sourceEnd &&
        range.to >= this.spec.sourcePos
    )
    wrap.classList.toggle('selected', selected)

    const bar = document.createElement('div')
    bar.className = 'table-editor-bar'
    bar.hidden = true
    // 工具条属于控件：拦下 mousedown，既不让 CodeMirror 抢事件，也不把焦点从输入框移走
    bar.addEventListener('mousedown', (event) => {
      event.preventDefault()
      event.stopPropagation()
    })
    bar.append(
      this.actionButton('insert-row', '插入行', () => this.mutate('insert-row')),
      this.actionButton('insert-col', '插入列', () => this.mutate('insert-col')),
      this.actionButton('delete-row', '删除行', () => this.mutate('delete-row')),
      this.actionButton('delete-col', '删除列', () => this.mutate('delete-col'))
    )
    const spacer = document.createElement('span')
    spacer.className = 'spacer'
    const source = this.actionButton('source', '源码', () => this.commit(view, true))
    source.classList.add('source')
    const done = this.actionButton('done', '完成', () => this.commit(view))
    done.classList.add('done')
    bar.append(spacer, source, done)

    const scroll = document.createElement('div')
    scroll.className = 'table-scroll'
    const table = document.createElement('table')
    // 高亮线画在表格上，用一条细线标出将要插入的行或列
    const line = document.createElement('div')
    line.className = 'table-insert-line'
    line.hidden = true
    const plus = document.createElement('button')
    plus.type = 'button'
    plus.className = 'table-insert'
    plus.textContent = '+'
    plus.hidden = true
    plus.setAttribute('aria-label', '在此处插入')
    // 加号是控件：按下时不抢走输入框焦点，也不把事件交给 CodeMirror
    plus.addEventListener('mousedown', (event) => {
      event.preventDefault()
      event.stopPropagation()
    })
    plus.addEventListener('click', (event) => {
      event.preventDefault()
      event.stopPropagation()
      this.insertAtPointer()
    })
    // 加号浮在表格外侧，不在 block 的移动范围内，单独接管进出以维持高亮
    plus.addEventListener('mouseenter', () => {
      this.cancelHide()
      this.setPlusActive(true)
    })
    plus.addEventListener('mouseleave', () => {
      this.setPlusActive(false)
      this.scheduleHide()
    })
    scroll.append(table)
    wrap.append(bar, scroll)

    // 阅读态点击表格：在捕获阶段就拦住，避免 CodeMirror 把光标移进表格块。
    // 只靠 WidgetType.ignoreEvent 在部分点击序列（双击、拖选）下仍可能漏给编辑器，
    // 一旦光标落进 block，即时渲染会立刻把整块切成源码。
    wrap.addEventListener(
      'mousedown',
      (event) => {
        if (this.editing || this.spec.locked) return
        event.preventDefault()
        event.stopPropagation()
        const cell = (event.target as HTMLElement).closest('th, td') as HTMLTableCellElement | null
        const parent = cell?.parentElement as HTMLTableRowElement | null
        const row = parent ? parent.rowIndex - 1 : -1
        this.active = { row: Math.max(-1, row), col: cell?.cellIndex ?? 0 }
        this.beginEdit(view)
      },
      true
    )
    wrap.addEventListener('focusout', (event) => this.onFocusOut(view, event))
    wrap.addEventListener('keydown', (event) => this.onKeydown(view, event))

    // 加号挂在卡片外层：阅读态被 overflow:hidden 裁掉，且要能悬停到表格边缘外侧。
    // 指针跟踪走共享的 document 监听，加号浮出 block 时也不会断档。
    const block = spacedBlock(wrap)
    block.classList.add('table-block')
    block.append(line, plus)
    block.addEventListener('mouseleave', () => this.scheduleHide())
    TableWidget.hoverTargets.add(this)
    if (!TableWidget.hoverBound) {
      TableWidget.hoverBound = true
      document.addEventListener('mousemove', TableWidget.dispatchHover)
      document.addEventListener('mousedown', TableWidget.dispatchPress, true)
    }

    this.wrap = wrap
    this.bar = bar
    this.tableEl = table
    this.block = block
    this.plus = plus
    this.line = line
    this.view = view
    this.renderTable()
    return block
  }

  /** 组件被回收时清掉挂在 document 上的监听。 */
  override destroy(): void {
    this.detachOutside?.()
    this.detachOutside = null
    TableWidget.hoverTargets.delete(this)
    this.cancelHide()
    this.editing = false
    this.wrap = null
    this.bar = null
    this.tableEl = null
    this.block = null
    this.plus = null
    this.line = null
    this.view = null
  }

  /** 表格内部的点击与输入由自己处理，光标不落进表格源码。 */
  override ignoreEvent(): boolean {
    return true
  }

  private actionButton(action: string, label: string, run: () => void): HTMLButtonElement {
    const button = document.createElement('button')
    button.type = 'button'
    button.dataset.action = action
    button.textContent = label
    button.addEventListener('click', (event) => {
      event.preventDefault()
      event.stopPropagation()
      run()
    })
    return button
  }

  /** 按当前模式重建表格 DOM，并同步工具条显隐与按钮可用状态。 */
  private renderTable(): void {
    const table = this.tableEl
    if (!table) return
    this.hidePlus()
    table.textContent = ''
    const thead = document.createElement('thead')
    thead.append(this.buildRow(-1, this.header, 'th'))
    table.append(thead)
    const tbody = document.createElement('tbody')
    this.rows.forEach((cells, index) => tbody.append(this.buildRow(index, cells, 'td')))
    table.append(tbody)
    if (this.bar) this.bar.hidden = !this.editing
    this.wrap?.classList.toggle('editing', this.editing)
    this.syncBar()
  }

  /** 阅读态渲染行内 Markdown，编辑态换成只保留原始文本的输入框。 */
  private buildRow(row: number, cells: string[], tag: 'th' | 'td'): HTMLTableRowElement {
    const tr = document.createElement('tr')
    cells.forEach((text, col) => {
      const cell = document.createElement(tag)
      cell.style.textAlign = this.aligns[col] ?? 'left'
      if (this.editing) {
        const input = document.createElement('input')
        input.type = 'text'
        input.className = 'cell-input'
        input.value = text
        input.dataset.cell = `${row}:${col}`
        input.setAttribute('aria-label', `${row === -1 ? '表头' : `第 ${row + 1} 行`}第 ${col + 1} 列`)
        cell.append(input)
      } else {
        cell.innerHTML = renderInlineMarkdown(text)
      }
      tr.append(cell)
    })
    return tr
  }

  private syncBar(): void {
    if (!this.bar) return
    const deleteRow = this.bar.querySelector<HTMLButtonElement>('[data-action="delete-row"]')
    const deleteCol = this.bar.querySelector<HTMLButtonElement>('[data-action="delete-col"]')
    if (deleteRow) deleteRow.disabled = this.active.row < 0 || !this.rows.length
    if (deleteCol) deleteCol.disabled = this.header.length <= 1
  }

  /**
   * 鼠标靠近行/列交界处时，在表格外侧浮出圆形加号，并在表格里画一条高亮线标出插入位置。
   * 加号默认灰色，鼠标移到它周围才转为强调色；鼠标离远后延迟收起。
   */
  private onHover(event: MouseEvent): void {
    if (this.spec.locked || !this.tableEl || !this.block || !this.plus || !this.line) return
    // 按住左键拖选正文期间保持安静：不浮出插入行/列按钮，也不画插入高亮线
    const onPlus =
      event.target instanceof Element && Boolean(event.target.closest('.table-insert'))
    if ((event.buttons & 1) !== 0 && !onPlus) {
      this.hidePlus()
      return
    }
    this.cancelHide()
    const tableRect = this.tableEl.getBoundingClientRect()
    const blockRect = this.block.getBoundingClientRect()
    // 编辑器按 80%–140% 做 CSS zoom：rect 是缩放后的视口像素，
    // 而 style.left/top 用的是未缩放的布局像素，换算时要按宽高比还原
    const scale = this.block.offsetWidth ? blockRect.width / this.block.offsetWidth : 1
    const x = event.clientX
    const y = event.clientY

    // 指针已经停在加号周围（加号浮在表格外侧）：保持显示并高亮，不重算位置
    const plusRect = this.plus.getBoundingClientRect()
    const plusReach = 8 * scale
    if (
      !this.plus.hidden &&
      x >= plusRect.left - plusReach &&
      x <= plusRect.right + plusReach &&
      y >= plusRect.top - plusReach &&
      y <= plusRect.bottom + plusReach
    ) {
      this.setPlusActive(true)
      return
    }

    const near = 10 * scale
    if (
      x < tableRect.left - near ||
      x > tableRect.right + near ||
      y < tableRect.top - near ||
      y > tableRect.bottom + near
    ) {
      this.scheduleHide()
      return
    }

    // 列边界：首列左缘是「插到第 0 列」，之后每列右缘是「插到该列之后」
    const colHits: Array<{ index: number; x: number; distance: number }> = []
    this.tableEl.querySelectorAll('thead th').forEach((cell, index) => {
      const rect = cell.getBoundingClientRect()
      if (index === 0) colHits.push({ index: 0, x: rect.left, distance: Math.abs(x - rect.left) })
      colHits.push({ index: index + 1, x: rect.right, distance: Math.abs(x - rect.right) })
    })

    // 行边界：表头底缘是第 0 条数据行，每条数据行的底缘是它之后的位置
    const headRow = this.tableEl.querySelector('thead tr')
    const rowHits: Array<{ index: number; y: number; distance: number }> = []
    if (headRow) {
      const rect = headRow.getBoundingClientRect()
      rowHits.push({ index: 0, y: rect.bottom, distance: Math.abs(y - rect.bottom) })
    }
    this.tableEl.querySelectorAll('tbody tr').forEach((row, index) => {
      const rect = row.getBoundingClientRect()
      rowHits.push({ index: index + 1, y: rect.bottom, distance: Math.abs(y - rect.bottom) })
    })

    // 只有贴近交界处才浮出加号：鼠标在单元格中间时不打扰阅读
    const limit = 9 * scale
    const colHit = colHits.sort((a, b) => a.distance - b.distance)[0]
    const rowHit = rowHits.sort((a, b) => a.distance - b.distance)[0]
    const useCol = Boolean(colHit && colHit.distance <= limit && (!rowHit || colHit.distance < rowHit.distance))
    const useRow = Boolean(rowHit && rowHit.distance <= limit && !useCol)
    if (!useCol && !useRow) {
      this.scheduleHide()
      return
    }

    const toLeft = (px: number): number => (px - blockRect.left) / scale
    const toTop = (px: number): number => (px - blockRect.top) / scale
    const size = TABLE_PLUS_SIZE

    if (useCol && colHit) {
      // 列：加号落在表格上边缘外侧；编辑态工具条紧贴表头，改骑在表头列间隙上，避免压住工具条
      this.hoverInsert = { kind: 'col', index: colHit.index }
      this.plus.style.left = `${toLeft(colHit.x) - size / 2}px`
      this.plus.style.top = this.editing
        ? `${toTop(tableRect.top) + 5}px`
        : `${toTop(tableRect.top) - size - TABLE_PLUS_GAP}px`
      this.plus.title = '在此处插入列'
      this.line.className = 'table-insert-line col'
      this.line.style.left = `${toLeft(colHit.x) - 1}px`
      this.line.style.top = `${toTop(tableRect.top)}px`
      this.line.style.width = '2px'
      this.line.style.height = `${tableRect.height / scale}px`
    } else if (rowHit) {
      // 行：加号完全落在表格左边缘外侧，横线贯穿整行间隙
      this.hoverInsert = { kind: 'row', index: rowHit.index }
      this.plus.style.left = `${toLeft(tableRect.left) - size - TABLE_PLUS_GAP}px`
      this.plus.style.top = `${toTop(rowHit.y) - size / 2}px`
      this.plus.title = '在此处插入行'
      this.line.className = 'table-insert-line row'
      this.line.style.left = `${toLeft(tableRect.left)}px`
      this.line.style.top = `${toTop(rowHit.y) - 1}px`
      this.line.style.width = `${tableRect.width / scale}px`
      this.line.style.height = '2px'
    }
    this.plus.hidden = false
    this.line.hidden = false

    // 加号刚被移到新位置，若鼠标正好落在它周围就直接高亮
    const nextPlusRect = this.plus.getBoundingClientRect()
    const reach = 6 * scale
    this.setPlusActive(
      x >= nextPlusRect.left - reach &&
        x <= nextPlusRect.right + reach &&
        y >= nextPlusRect.top - reach &&
        y <= nextPlusRect.bottom + reach
    )
  }

  private hidePlus(): void {
    this.cancelHide()
    this.hoverInsert = null
    this.setPlusActive(false)
    if (this.plus) this.plus.hidden = true
    if (this.line) this.line.hidden = true
  }

  /** 延迟收起加号：留出鼠标从表格移到外侧加号的时间。 */
  private scheduleHide(): void {
    if (this.hideTimer !== null) return
    this.hideTimer = window.setTimeout(() => {
      this.hideTimer = null
      this.hidePlus()
    }, TABLE_PLUS_HIDE_DELAY)
  }

  private cancelHide(): void {
    if (this.hideTimer === null) return
    window.clearTimeout(this.hideTimer)
    this.hideTimer = null
  }

  /** 加号与高亮线的强调态：默认灰，鼠标靠近才亮起来。 */
  private setPlusActive(active: boolean): void {
    this.plus?.classList.toggle('active', active)
    this.line?.classList.toggle('active', active)
  }

  /** 点击悬浮加号：按它当前的指向插入一行或一列。 */
  private insertAtPointer(): void {
    const target = this.hoverInsert
    this.hidePlus()
    if (!target) return
    if (this.editing) {
      this.mutate(target.kind === 'col' ? 'insert-col' : 'insert-row', target.index)
      return
    }
    // 阅读态也能直接插行/插列：改模型并回写，不进入编辑态
    if (target.kind === 'row') this.insertRowAt(target.index)
    else this.insertColAt(target.index)
  }

  /**
   * 阅读态直接插行：模型改完立即回写文档。
   * 回写会生成新的 Widget（源码区间变了），旧节点随之被回收。
   */
  private insertRowAt(index: number): void {
    const view = this.view
    if (!view || this.spec.locked) return
    const at = Math.max(0, Math.min(this.rows.length, index))
    this.rows.splice(at, 0, new Array(this.header.length).fill(''))
    view.dispatch({
      changes: {
        from: this.spec.sourcePos,
        to: this.spec.sourceEnd,
        insert: serializeTable(this.header, this.rows, this.aligns)
      }
    })
  }

  /**
   * 阅读态直接插列：表头与所有数据行在同一位置补一个空单元格后整表回写。
   * 对齐方式沿用左邻列，避免新列把原有对齐打乱。
   */
  private insertColAt(index: number): void {
    const view = this.view
    if (!view || this.spec.locked) return
    const at = Math.max(0, Math.min(this.header.length, index))
    this.header.splice(at, 0, '')
    this.rows = this.rows.map((row) => {
      const next = [...row]
      next.splice(at, 0, '')
      return next
    })
    this.aligns.splice(at, 0, this.aligns[Math.max(0, at - 1)] ?? 'left')
    view.dispatch({
      changes: {
        from: this.spec.sourcePos,
        to: this.spec.sourceEnd,
        insert: serializeTable(this.header, this.rows, this.aligns)
      }
    })
  }

  /** 从阅读态切换到编辑态，并监听组件外的按下事件以便回写。 */
  private beginEdit(view: EditorView): void {
    if (this.editing || this.spec.locked) return
    this.editing = true
    this.renderTable()
    window.requestAnimationFrame(() => this.focusCell(this.active.row, this.active.col))
    const handler = (event: MouseEvent): void => {
      const target = event.target as Node | null
      // 加号挂在卡片外层，判定范围要用整个 block，否则点加号会被当成“点外面”先回写
      if (target && this.block?.contains(target)) return
      this.commit(view)
    }
    document.addEventListener('mousedown', handler, true)
    this.detachOutside = () => document.removeEventListener('mousedown', handler, true)
  }

  private onFocusOut(view: EditorView, event: FocusEvent): void {
    if (!this.editing || this.rebuilding) return
    const next = event.relatedTarget as Node | null
    if (next && this.wrap?.contains(next)) return
    this.commit(view)
  }

  private onKeydown(view: EditorView, event: KeyboardEvent): void {
    if (!this.editing) return
    const target = event.target as HTMLElement | null
    if (!target?.classList.contains('cell-input')) return
    if (event.key === 'Escape') {
      event.preventDefault()
      this.cancel()
      return
    }
    if (event.key === 'Enter' && (event.ctrlKey || event.metaKey)) {
      event.preventDefault()
      this.commit(view)
      return
    }
    if (event.key === 'Enter') {
      event.preventDefault()
      this.moveCell(event.shiftKey ? -1 : 1, 0)
      return
    }
    if (event.key === 'Tab') {
      event.preventDefault()
      this.moveCell(0, event.shiftKey ? -1 : 1)
    }
  }

  /** 按整张表的顺序移动焦点：Tab 横向循环，Enter 在同一列上下移动。 */
  private moveCell(rowDelta: number, colDelta: number): void {
    const columns = Math.max(1, this.header.length)
    const total = (this.rows.length + 1) * columns
    let index = (this.active.row + 1) * columns + this.active.col
    index += colDelta ? colDelta : rowDelta * columns
    index = Math.max(0, Math.min(total - 1, index))
    this.focusCell(Math.floor(index / columns) - 1, index % columns)
  }

  private focusCell(row: number, col: number): void {
    const input = this.wrap?.querySelector<HTMLInputElement>(`input[data-cell="${row}:${col}"]`)
    if (!input) return
    this.active = { row, col }
    input.focus()
    input.select()
    this.syncBar()
  }

  /** 把输入框里的值收回内存模型，供增删行列后重建不失内容。 */
  private capture(): void {
    if (!this.wrap) return
    for (const input of this.wrap.querySelectorAll<HTMLInputElement>('input[data-cell]')) {
      const [rowText, colText] = (input.dataset.cell ?? '-1:0').split(':')
      const row = Number(rowText)
      const col = Number(colText)
      if (row === -1) {
        if (col < this.header.length) this.header[col] = input.value
        continue
      }
      const cells = this.rows[row]
      if (cells && col < cells.length) cells[col] = input.value
    }
  }

  /** 在活动行下方插入一行；`at` 用于悬浮加号指定的精确插入位置。 */
  private mutate(
    action: 'insert-row' | 'insert-col' | 'delete-row' | 'delete-col',
    at?: number
  ): void {
    if (!this.editing) return
    this.capture()
    const { row, col } = this.active
    if (action === 'insert-row') {
      const index = Math.max(0, Math.min(this.rows.length, at ?? row + 1))
      this.rows.splice(index, 0, new Array(this.header.length).fill(''))
      this.active = { row: index, col }
    } else if (action === 'insert-col') {
      const index = Math.max(0, Math.min(this.header.length, at ?? col + 1))
      this.header.splice(index, 0, '')
      for (const cells of this.rows) cells.splice(index, 0, '')
      this.aligns.splice(index, 0, 'left')
      this.active = { row, col: index }
    } else if (action === 'delete-row') {
      if (row < 0 || row >= this.rows.length) return
      this.rows.splice(row, 1)
      this.active = { row: Math.min(row, this.rows.length - 1), col }
    } else {
      if (this.header.length <= 1) return
      this.header.splice(col, 1)
      for (const cells of this.rows) cells.splice(col, 1)
      this.aligns.splice(col, 1)
      this.active = { row, col: Math.min(col, this.header.length - 1) }
    }
    // 重建 DOM 时焦点会短暂丢失，先标记避免触发回写，重建后立刻交还焦点
    this.rebuilding = true
    this.renderTable()
    window.requestAnimationFrame(() => {
      this.focusCell(this.active.row, this.active.col)
      this.rebuilding = false
    })
  }

  /** 回写表格；`toSource` 为真时把光标放到表格起点，方便继续改源码。 */
  private commit(view: EditorView, toSource = false): void {
    if (!this.editing) return
    this.capture()
    const markdown = serializeTable(this.header, this.rows, this.aligns)
    this.editing = false
    this.detachOutside?.()
    this.detachOutside = null
    const from = this.spec.sourcePos
    const to = this.spec.sourceEnd
    const unchanged = view.state.doc.sliceString(from, to) === markdown
    if (unchanged) {
      this.renderTable()
      if (toSource) {
        view.dispatch({ selection: EditorSelection.cursor(Math.min(from, view.state.doc.length)) })
        view.focus()
      }
      return
    }
    view.dispatch({
      changes: { from, to, insert: markdown },
      ...(toSource ? { selection: EditorSelection.cursor(from) } : {})
    })
    if (toSource) view.focus()
  }

  /** 放弃本次编辑，恢复到进入编辑前的表格内容。 */
  private cancel(): void {
    if (!this.editing) return
    this.editing = false
    this.detachOutside?.()
    this.detachOutside = null
    this.header = [...this.base.header]
    this.rows = this.base.rows.map((row) => [...row])
    this.aligns = [...this.base.aligns]
    this.renderTable()
  }
}

interface CodeSpec {
  code: string
  lang: string
  sourcePos: number
  /** 页面锁定：点击不再进入源码，仅保留复制。 */
  locked?: boolean
}

/** 渲染带语言标记和语法高亮的代码块。 */
export class CodeBlockWidget extends WidgetType {
  /** 接收代码块正文、语言及源码定位数据。 */
  constructor(readonly spec: CodeSpec) {
    super()
  }

  /** 比较同类装饰实例中影响渲染的数据，供 CodeMirror 判断能否复用 DOM。 */
  override eq(other: WidgetType): boolean {
    if (!(other instanceof CodeBlockWidget)) return false
    return (
      other.spec.code === this.spec.code &&
      other.spec.lang === this.spec.lang &&
      other.spec.sourcePos === this.spec.sourcePos &&
      other.spec.locked === this.spec.locked
    )
  }

  /** 构造当前 Markdown 装饰对应的浏览器节点。 */
  override toDOM(view: EditorView): HTMLElement {
    const wrap = document.createElement('div')
    wrap.className = 'cm-widget-code'
    const head = document.createElement('div')
    head.className = 'code-head'
    const label = document.createElement('span')
    label.textContent = this.spec.lang || 'text'
    const copy = document.createElement('button')
    copy.type = 'button'
    copy.textContent = '复制'
    copy.addEventListener('click', async (event) => {
      event.stopPropagation()
      // 渲染进程禁用了所有 Web 权限，navigator.clipboard 会直接 reject，必须走主进程剪贴板
      try {
        await window.api.app.writeClipboardText(this.spec.code)
        copy.textContent = '复制成功'
      } catch {
        copy.textContent = '复制失败'
      }
      window.setTimeout(() => {
        copy.textContent = '复制'
      }, 1600)
    })
    head.append(label, copy)
    // 顶部工具条属于控件而不是正文：拦下 mousedown，
    // 否则浏览器会把光标移进代码块，livePreview 立刻切成源码，按钮还没等到 click 就被销毁了
    head.addEventListener('mousedown', (event) => {
      event.preventDefault()
      event.stopPropagation()
    })
    const pre = document.createElement('pre')
    const code = document.createElement('code')
    code.className = 'hljs'
    code.innerHTML = highlightCode(this.spec.code, this.spec.lang)
    pre.append(code)
    wrap.append(head, pre)
    if (!this.spec.locked) {
      wrap.addEventListener('click', (event) => {
        if ((event.target as HTMLElement).closest('.code-head')) return
        view.dispatch({
          selection: EditorSelection.cursor(Math.min(this.spec.sourcePos, view.state.doc.length)),
          scrollIntoView: true
        })
        view.focus()
      })
    }
    return spacedBlock(wrap)
  }

  /**
   * 复制按钮上的事件交给 DOM 自己处理。
   * 否则 CodeMirror 会把这次点击当成"点进代码块"，光标落到 fence 上，
   * 块立刻切成源码形态——看起来就像"点了复制却跳成了源码"。
   */
  override ignoreEvent(event: Event): boolean {
    return Boolean((event.target as HTMLElement | null)?.closest?.('.code-head'))
  }
}

const mermaidCache = new Map<string, string>()

/** 异步渲染 Mermaid 图表，并处理渲染期间的占位与失败状态。 */
export class MermaidWidget extends WidgetType {
  /** 接收图表定义和编辑环境参数，供异步绘制使用。 */
  constructor(
    readonly code: string,
    readonly dark: boolean,
    readonly sourcePos: number,
    readonly locked = false
  ) {
    super()
  }

  /** 比较同类装饰实例中影响渲染的数据，供 CodeMirror 判断能否复用 DOM。 */
  override eq(other: WidgetType): boolean {
    return (
      other instanceof MermaidWidget &&
      other.code === this.code &&
      other.dark === this.dark &&
      other.locked === this.locked
    )
  }

  /** 构造当前 Markdown 装饰对应的浏览器节点。 */
  override toDOM(view: EditorView): HTMLElement {
    const wrap = document.createElement('div')
    wrap.className = 'cm-widget-mermaid'
    const key = `${this.dark ? 'd' : 'l'}:${this.code}`
    const cached = mermaidCache.get(key)
    if (cached) {
      wrap.innerHTML = cached
      const element = wrap.querySelector('svg')
      if (element) {
        element.removeAttribute('height')
        element.style.width = '100%'
        element.style.maxWidth = '100%'
        element.style.height = 'auto'
      }
    } else {
      wrap.textContent = '正在渲染图表…'
      void renderMermaidToSvg(this.code, this.dark)
        .then((svg) => {
          mermaidCache.set(key, svg)
          if (wrap.isConnected) {
            wrap.innerHTML = svg
            const element = wrap.querySelector('svg')
            if (element) {
              element.removeAttribute('height')
              element.style.width = '100%'
              element.style.maxWidth = '100%'
              element.style.height = 'auto'
            }
          }
        })
        .catch((error: unknown) => {
          wrap.innerHTML = `<div class="mermaid-error">图表渲染失败：${
            error instanceof Error ? error.message.replace(/</g, '&lt;') : '未知错误'
          }</div>`
        })
    }
    wrap.addEventListener('click', (event) => {
      if (this.locked) return
      if ((event.target as HTMLElement).closest('svg')) return
      view.dispatch({ selection: EditorSelection.cursor(Math.min(this.sourcePos, view.state.doc.length)) })
      view.focus()
    })
    return wrap
  }

  /** 向 CodeMirror 声明是否忽略属于当前装饰的事件。 */
  override ignoreEvent(): boolean {
    return false
  }
}

/** 用公式渲染器展示 Markdown 中的数学表达式。 */
export class MathWidget extends WidgetType {
  /** 接收公式源码及显示配置。 */
  constructor(
    readonly tex: string,
    readonly display: boolean,
    readonly sourcePos: number,
    readonly locked = false
  ) {
    super()
  }

  /** 比较同类装饰实例中影响渲染的数据，供 CodeMirror 判断能否复用 DOM。 */
  override eq(other: WidgetType): boolean {
    return (
      other instanceof MathWidget &&
      other.tex === this.tex &&
      other.display === this.display &&
      other.locked === this.locked
    )
  }

  /** 构造当前 Markdown 装饰对应的浏览器节点。 */
  override toDOM(view: EditorView): HTMLElement {
    const wrap = document.createElement(this.display ? 'div' : 'span')
    wrap.className = 'cm-widget-math'
    try {
      katex.render(this.tex, wrap, {
        displayMode: this.display,
        throwOnError: false,
        trust: false,
        strict: false
      })
    } catch {
      wrap.textContent = this.tex
    }
    wrap.addEventListener('click', () => {
      if (this.locked) return
      view.dispatch({
        selection: EditorSelection.cursor(Math.min(this.sourcePos, view.state.doc.length)),
        scrollIntoView: true
      })
      view.focus()
    })
    return wrap
  }

  /** 向 CodeMirror 声明是否忽略属于当前装饰的事件。 */
  override ignoreEvent(): boolean {
    return false
  }
}

/** 展示任务项复选框，并将用户切换映射回 Markdown 标记。 */
export class TaskCheckboxWidget extends WidgetType {
  /** 记录复选框的状态和任务标记所在位置。 */
  constructor(
    readonly checked: boolean,
    readonly markerPos: number,
    readonly locked = false
  ) {
    super()
  }

  /** 比较同类装饰实例中影响渲染的数据，供 CodeMirror 判断能否复用 DOM。 */
  override eq(other: WidgetType): boolean {
    return (
      other instanceof TaskCheckboxWidget &&
      other.checked === this.checked &&
      other.markerPos === this.markerPos &&
      other.locked === this.locked
    )
  }

  /** 构造当前 Markdown 装饰对应的浏览器节点。 */
  override toDOM(view: EditorView): HTMLElement {
    const input = document.createElement('input')
    input.type = 'checkbox'
    input.className = 'cm-task-checkbox'
    input.checked = this.checked
    input.disabled = this.locked
    input.setAttribute('aria-label', this.checked ? '标记为未完成' : '标记为已完成')
    input.addEventListener('change', () => {
      if (this.locked) return
      const insert = input.checked ? '[x]' : '[ ]'
      view.dispatch({
        changes: { from: this.markerPos, to: this.markerPos + 3, insert }
      })
    })
    input.addEventListener('click', (event) => event.stopPropagation())
    return input
  }

  /** 向 CodeMirror 声明是否忽略属于当前装饰的事件。 */
  override ignoreEvent(): boolean {
    return false
  }
}

/** 把 `:smile:` 这类简码替换为实际表情，仅用于即时渲染。 */
export class EmojiWidget extends WidgetType {
  /** 保存简码对应的 Unicode 表情。 */
  constructor(readonly emoji: string) {
    super()
  }

  /** 比较同类装饰实例中影响渲染的数据，供 CodeMirror 判断能否复用 DOM。 */
  override eq(other: WidgetType): boolean {
    return other instanceof EmojiWidget && other.emoji === this.emoji
  }

  /** 构造当前 Markdown 装饰对应的浏览器节点。 */
  override toDOM(): HTMLElement {
    const span = document.createElement('span')
    span.className = 'cm-md-emoji'
    span.textContent = this.emoji
    return span
  }

  /** 向 CodeMirror 声明是否忽略属于当前装饰的事件。 */
  override ignoreEvent(): boolean {
    return false
  }
}

/** 目录条目：标题层级、纯文本和源码位置。 */
export interface TocEntry {
  level: number
  text: string
  pos: number
}

/**
 * 即时渲染中的 `[TOC]`：按当前文稿标题生成目录，点击可定位到标题。
 * 锁定页面时只滚动，不移动光标，避免回到源码。
 */
export class TocWidget extends WidgetType {
  /** 保存目录条目与锁定状态。 */
  constructor(
    readonly entries: TocEntry[],
    readonly locked = false
  ) {
    super()
  }

  /** 比较同类装饰实例中影响渲染的数据，供 CodeMirror 判断能否复用 DOM。 */
  override eq(other: WidgetType): boolean {
    if (!(other instanceof TocWidget)) return false
    return other.locked === this.locked && JSON.stringify(other.entries) === JSON.stringify(this.entries)
  }

  /** 构造目录卡片；条目点击按锚点位置滚动。 */
  override toDOM(view: EditorView): HTMLElement {
    const wrap = document.createElement('div')
    wrap.className = 'cm-widget-toc'
    const title = document.createElement('div')
    title.className = 'toc-title'
    title.textContent = '目录'
    wrap.append(title)
    if (!this.entries.length) {
      const empty = document.createElement('div')
      empty.className = 'toc-empty'
      empty.textContent = '还没有标题，写下 ## 二级标题后这里会自动生成。'
      wrap.append(empty)
      return spacedBlock(wrap)
    }
    const list = document.createElement('ul')
    for (const entry of this.entries) {
      const item = document.createElement('li')
      item.style.paddingLeft = `${Math.max(0, entry.level - 1) * 14}px`
      const link = document.createElement('a')
      link.textContent = entry.text
      link.href = '#'
      // 按下就吞掉事件：否则 CodeMirror 会把光标放进目录块，卡片当场被替换成 [TOC] 源码，
      // 链接节点随之销毁、click 根本不会到达，表现为「点了没反应还翻出源码」。
      link.addEventListener('mousedown', (event) => {
        event.preventDefault()
        event.stopPropagation()
      })
      link.addEventListener('click', (event) => {
        event.preventDefault()
        event.stopPropagation()
        view.dom.dispatchEvent(new CustomEvent('moye-outline-jump', { bubbles: true, detail: entry.pos }))
      })
      item.append(link)
      list.append(item)
    }
    wrap.append(list)
    return spacedBlock(wrap)
  }

  /** 向 CodeMirror 声明是否忽略属于当前装饰的事件。 */
  override ignoreEvent(): boolean {
    return false
  }
}

/** 以装饰节点显示尚未写入正文的续写文本。 */
export class GhostTextWidget extends WidgetType {
  /** 保存需要以幽灵文本形式展示的候选。 */
  constructor(readonly text: string) {
    super()
  }

  /** 比较同类装饰实例中影响渲染的数据，供 CodeMirror 判断能否复用 DOM。 */
  override eq(other: WidgetType): boolean {
    return other instanceof GhostTextWidget && other.text === this.text
  }

  /** 构造当前 Markdown 装饰对应的浏览器节点。 */
  override toDOM(): HTMLElement {
    const wrap = document.createElement('span')
    wrap.className = 'cm-ghost-text'
    wrap.textContent = this.text
    const hint = document.createElement('span')
    hint.className = 'cm-ghost-hint'
    hint.textContent = 'Tab 接受 · Esc 忽略'
    wrap.append(hint)
    return wrap
  }

  /** 向 CodeMirror 声明是否忽略属于当前装饰的事件。 */
  override ignoreEvent(): boolean {
    return false
  }
}
