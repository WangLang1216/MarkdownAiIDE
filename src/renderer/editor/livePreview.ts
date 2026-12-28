/**
 * 实时渲染装饰：把 Markdown 源码排版成接近成稿的视觉，但不改变文档文本。
 * 光标所在行/块显示源码以便编辑；离开后显示标题、表格、图片、公式与图表。
 *
 * 注意：CodeMirror 6 规定 block 级替换装饰必须由 StateField 提供，
 * 因此表格/代码块/公式/图表等整块 Widget 放在 StateField 中，
 * 行内标记与行样式仍由 ViewPlugin 按可视区域计算。
 */

import {
  Decoration,
  EditorView,
  ViewPlugin,
  type DecorationSet,
  type ViewUpdate,
  type WidgetType
} from '@codemirror/view'
import { EditorSelection, StateEffect, StateField, type EditorState, type Range, type Text } from '@codemirror/state'
import { definitionPrefixLength, findHeadingId, isTocLine, parseHeadingLine } from '@shared/markdown/extended'
import { emojiFor } from '../lib/emoji'
import {
  CodeBlockWidget,
  EmojiWidget,
  HrWidget,
  ImageWidget,
  MathWidget,
  MermaidWidget,
  TableWidget,
  TaskCheckboxWidget,
  TocWidget,
  type TableSpec,
  type TocEntry
} from './widgets'

/** 触发实时预览装饰的重新计算，无需修改源码。 */
export const liveRefreshEffect = StateEffect.define<null>()

type BlockType =
  | 'text'
  | 'heading'
  | 'quote'
  | 'list'
  | 'task'
  | 'fence'
  | 'table'
  | 'hr'
  | 'frontmatter'
  | 'math'
  | 'deflist'

interface LiveBlock {
  type: BlockType
  fromLine: number
  toLine: number
  level?: number
  lang?: string
  prefixLength?: number
  markerPos?: number
  markerStart?: number
  markerLength?: number
  ordered?: boolean
  checked?: boolean
}

interface BlockIndex {
  blocks: LiveBlock[]
  byLine: Array<LiveBlock | null>
}

const ATX = /^ {0,3}(#{1,6})(?:[ \t]+(.*?))?[ \t]*$/
const FENCE = /^ {0,3}(`{3,}|~{3,})(.*)$/
const HR = /^ {0,3}([-*_])(?:[ \t]*\1){2,}[ \t]*$/
const QUOTE = /^ {0,3}>[ \t]?/
const LIST = /^(\s*)([-*+]|\d+[.)])[ \t]+/
const IMAGE_ONLY = /^\s*!\[([^\]]*)\]\(([^)\s]+)(?:\s+"[^"]*")?\)\s*$/

function buildIndex(doc: Text): BlockIndex {
  const byLine: Array<LiveBlock | null> = new Array(doc.lines + 1).fill(null)
  const blocks: LiveBlock[] = []

  const register = (block: LiveBlock): void => {
    blocks.push(block)
    for (let line = block.fromLine; line <= block.toLine; line += 1) byLine[line] = block
  }

  let lineNo = 1
  if (doc.lines > 1 && doc.line(1).text.trim() === '---') {
    for (let line = 2; line <= Math.min(doc.lines, 60); line += 1) {
      const value = doc.line(line).text.trim()
      if (value === '---' || value === '...') {
        register({ type: 'frontmatter', fromLine: 1, toLine: line })
        lineNo = line + 1
        break
      }
    }
  }

  while (lineNo <= doc.lines) {
    const line = doc.line(lineNo)
    const text = line.text

    const fence = FENCE.exec(text)
    if (fence) {
      const marker = fence[1]
      let closing = doc.lines
      for (let next = lineNo + 1; next <= doc.lines; next += 1) {
        const candidate = doc.line(next).text.trim()
        if (
          /^(`{3,}|~{3,})$/.test(candidate) &&
          candidate[0] === marker[0] &&
          candidate.length >= marker.length
        ) {
          closing = next
          break
        }
      }
      register({
        type: 'fence',
        fromLine: lineNo,
        toLine: closing,
        lang: fence[2].trim().split(/\s+/)[0] ?? ''
      })
      lineNo = closing + 1
      continue
    }

    if (text.trimStart().startsWith('$$')) {
      let closing = lineNo
      const firstContent = text.trimStart().slice(2)
      if (!(firstContent.trim().endsWith('$$') && firstContent.trim().length > 2)) {
        for (let next = lineNo + 1; next <= doc.lines; next += 1) {
          if (doc.line(next).text.trim().endsWith('$$')) {
            closing = next
            break
          }
        }
      }
      register({ type: 'math', fromLine: lineNo, toLine: closing })
      lineNo = closing + 1
      continue
    }

    if (text.trimStart().startsWith('|') && lineNo < doc.lines) {
      const nextLine = doc.line(lineNo + 1).text
      if (/^\s*\|?[\s:|-]+\|/.test(nextLine) && nextLine.includes('-')) {
        let closing = lineNo + 1
        while (
          closing < doc.lines &&
          doc
            .line(closing + 1)
            .text.trimStart()
            .startsWith('|')
        )
          closing += 1
        register({ type: 'table', fromLine: lineNo, toLine: closing })
        lineNo = closing + 1
        continue
      }
    }

    const heading = ATX.exec(text)
    if (heading) {
      const prefix = /^( {0,3}#{1,6}[ \t]+)/.exec(text)?.[1].length ?? heading[1].length
      register({
        type: 'heading',
        fromLine: lineNo,
        toLine: lineNo,
        level: heading[1].length,
        prefixLength: prefix
      })
      lineNo += 1
      continue
    }

    if (HR.test(text)) {
      register({ type: 'hr', fromLine: lineNo, toLine: lineNo })
      lineNo += 1
      continue
    }

    const quote = QUOTE.exec(text)
    if (quote) {
      register({ type: 'quote', fromLine: lineNo, toLine: lineNo, prefixLength: quote[0].length })
      lineNo += 1
      continue
    }

    const list = LIST.exec(text)
    if (list) {
      const markerStart = list[1].length
      const spacing = text.slice(markerStart + list[2].length).match(/^[ \t]+/)?.[0].length ?? 0
      const markerEnd = markerStart + list[2].length + spacing
      const taskMatch = /^\[([ xX])\](?=[ \t])/.exec(text.slice(markerEnd))
      if (taskMatch) {
        register({
          type: 'task',
          fromLine: lineNo,
          toLine: lineNo,
          markerPos: line.from + markerEnd,
          markerStart: line.from + markerStart,
          markerLength: markerEnd - markerStart,
          checked: taskMatch[1].toLowerCase() === 'x'
        })
      } else {
        register({
          type: 'list',
          fromLine: lineNo,
          toLine: lineNo,
          markerStart: line.from + markerStart,
          markerLength: markerEnd - markerStart,
          ordered: /\d/.test(list[2])
        })
      }
      lineNo += 1
      continue
    }

    // 定义列表：术语行 + 连续以 ": " 开头的定义行
    if (lineNo < doc.lines && definitionPrefixLength(doc.line(lineNo + 1).text) > 0) {
      let closing = lineNo + 1
      while (closing < doc.lines && definitionPrefixLength(doc.line(closing + 1).text) > 0) closing += 1
      register({ type: 'deflist', fromLine: lineNo, toLine: closing })
      lineNo = closing + 1
      continue
    }

    register({ type: 'text', fromLine: lineNo, toLine: lineNo })
    lineNo += 1
  }

  return { blocks, byLine }
}

/* ------------------------------------------------------------------ */
/* 整块 Widget（StateField 提供，符合 block decoration 规则）            */
/* ------------------------------------------------------------------ */

/** 提供实时预览计算使用的文稿上下文、配色和图片加载偏好。 */
export interface LivePreviewOptions {
  /** 文稿会话标识；用于关联标签、编辑请求或历史记录。 */
  documentId: () => string | null
  /** 控制该渲染场景是否加载远程图片。 */
  loadRemoteImages: () => boolean
  /** 控制公式、图表或页面使用深色渲染模式。 */
  dark: () => boolean
  /** 页面锁定时始终保持渲染形态，不因光标或点击回退到源码。 */
  locked: () => boolean
}

/** 独立成行的图片块：整行只有一张图片，正文里可能是一大段 base64。 */
function isImageBlock(state: EditorState, block: LiveBlock): boolean {
  if (block.type !== 'text' || block.fromLine !== block.toLine) return false
  return IMAGE_ONLY.test(state.doc.line(block.fromLine).text)
}

function shouldShowSource(state: EditorState, block: LiveBlock, locked: boolean): boolean {
  // 锁定：无论光标、选区或点击，都把块保留为渲染形态
  if (locked) return false
  const from = state.doc.line(block.fromLine).from
  const to = state.doc.line(block.toLine).to
  // 图片按整体处理：光标停在行的两端只是「路过」图片，不算进入源码。
  // 否则在图片尾部按左键会把整行 base64 摊开，正文被挤成一堵墙；
  // 只有编辑位置真正落在源码内部（如查找命中）才回退成源码。
  if (isImageBlock(state, block)) {
    return state.selection.ranges.some((range) => range.head > from && range.head < to)
  }
  // 表格被非空选区选中时保持渲染形态，方便按原样式复制；
  // 只有折叠光标真正落入表格源码（如「源码」按钮、键盘移入）才回退到源码编辑。
  if (block.type === 'table') {
    return state.selection.ranges.some(
      (range) => range.empty && range.head >= from && range.head <= to
    )
  }
  const headLine = state.doc.lineAt(state.selection.main.head).number
  if (headLine >= block.fromLine && headLine <= block.toLine) return true
  return state.selection.ranges.some(
    (range) => range.from !== range.to && range.from <= to && range.to >= from
  )
}

/** 收集文稿标题，供即时渲染的目录卡片使用。 */
function headingEntries(state: EditorState, blocks: LiveBlock[]): TocEntry[] {
  const entries: TocEntry[] = []
  for (const block of blocks) {
    if (block.type !== 'heading') continue
    const line = state.doc.line(block.fromLine)
    const { text } = parseHeadingLine(line.text)
    if (!text) continue
    entries.push({ level: block.level ?? 1, text, pos: line.from })
  }
  return entries
}

function widgetForBlock(
  block: LiveBlock,
  state: EditorState,
  options: LivePreviewOptions,
  locked: boolean,
  blocks: LiveBlock[]
): WidgetType | null {
  const from = state.doc.line(block.fromLine).from
  const dark = options.dark()

  if (block.type === 'table') {
    const lines: string[] = []
    for (let number = block.fromLine; number <= block.toLine; number += 1)
      lines.push(state.doc.line(number).text)
    const spec = parseTableLines(lines)
    spec.sourcePos = from
    spec.sourceEnd = state.doc.line(block.toLine).to
    spec.locked = locked
    return new TableWidget(spec)
  }

  if (block.type === 'fence') {
    const content: string[] = []
    for (let number = block.fromLine + 1; number < block.toLine; number += 1)
      content.push(state.doc.line(number).text)
    const code = content.join('\n')
    return block.lang?.toLowerCase() === 'mermaid'
      ? new MermaidWidget(code, dark, from, locked)
      : new CodeBlockWidget({ code, lang: block.lang ?? '', sourcePos: from, locked })
  }

  if (block.type === 'math') {
    const lines: string[] = []
    for (let number = block.fromLine; number <= block.toLine; number += 1)
      lines.push(state.doc.line(number).text)
    let tex: string
    if (lines.length === 1) {
      tex = lines[0].trim().replace(/^\$\$/, '').replace(/\$\$$/, '')
    } else {
      const parts = [...lines]
      parts[0] = parts[0].replace(/^\s*\$\$/, '')
      parts[parts.length - 1] = parts[parts.length - 1].replace(/\$\$\s*$/, '')
      tex = parts.join('\n')
    }
    return new MathWidget(tex.trim(), true, from, locked)
  }

  if (block.type === 'hr') return new HrWidget(from, locked)

  if (block.type === 'text') {
    const line = state.doc.line(block.fromLine)
    if (isTocLine(line.text)) return new TocWidget(headingEntries(state, blocks), locked)
    const match = IMAGE_ONLY.exec(line.text)
    if (match) {
      // 说明文字从「![」之后开始；行首空格也算在 match[0] 里
      const altFrom = from + match[0].indexOf('![') + 2
      return new ImageWidget({
        documentId: options.documentId(),
        raw: match[2],
        alt: match[1],
        block: true,
        loadRemote: options.loadRemoteImages(),
        sourceFrom: from,
        sourceTo: line.to,
        altFrom,
        altTo: altFrom + match[1].length
      })
    }
  }
  return null
}

/** 块级 Widget 与「原子区间」共用一次扫描结果：整块替换装饰 + 光标需整体跨过的范围。 */
interface BlockLayer {
  decorations: DecorationSet
  atoms: DecorationSet
}

function buildBlockLayer(state: EditorState, options: LivePreviewOptions): BlockLayer {
  const index = buildIndex(state.doc)
  const locked = options.locked()
  const ranges: Range<Decoration>[] = []
  // 渲染态的图片块整行都是 base64：声明成原子区间后，左右键/上下键/拖选
  // 都会一次跨过整张图片，而不会停在源码中间。
  const atoms: Range<Decoration>[] = []
  for (const block of index.blocks) {
    if (
      block.type !== 'table' &&
      block.type !== 'fence' &&
      block.type !== 'math' &&
      block.type !== 'hr' &&
      block.type !== 'text'
    ) {
      continue
    }
    if (shouldShowSource(state, block, locked)) continue
    const from = state.doc.line(block.fromLine).from
    const to = state.doc.line(block.toLine).to
    // 区间连带行尾换行一起算：否则光标会先停在图片尾部（行末）再跨过去，
    // 一次按键只走到图片边缘，看起来像「没跳过」。
    if (isImageBlock(state, block)) {
      atoms.push(Decoration.mark({}).range(from, Math.min(to + 1, state.doc.length)))
    }
    const widget = widgetForBlock(block, state, options, locked, index.blocks)
    if (!widget) continue
    ranges.push(Decoration.replace({ widget, block: true }).range(from, to))
  }
  return { decorations: Decoration.set(ranges, true), atoms: Decoration.set(atoms, true) }
}

function blockDecorationField(options: LivePreviewOptions) {
  return StateField.define<BlockLayer>({
    create: (state) => buildBlockLayer(state, options),
    update(value, transaction) {
      // 输入法组合期间不重建块级 Widget，避免 DOM 替换打断上屏
      if (transaction.isUserEvent('input.type.compose')) {
        if (!transaction.docChanged) return value
        // 但旧装饰必须随文档映射：留用旧区间会让整块 Widget 盖到错位的行上，
        // 换行数量变化时直接重建，避免映射出与行边界不对齐的块范围。
        if (transaction.startState.doc.lines !== transaction.state.doc.lines) {
          return buildBlockLayer(transaction.state, options)
        }
        return {
          decorations: value.decorations.map(transaction.changes),
          atoms: value.atoms.map(transaction.changes)
        }
      }
      const refresh = transaction.effects.some((effect) => effect.is(liveRefreshEffect))
      if (transaction.docChanged || transaction.selection !== undefined || refresh) {
        return buildBlockLayer(transaction.state, options)
      }
      return value
    },
    provide: (field) => [
      EditorView.decorations.from(field, (value) => value.decorations),
      // 切换源码模式时字段会随扩展一起摘掉，取值时留个兜底，避免重配过程中读到空字段
      EditorView.atomicRanges.of((view) => view.state.field(field, false)?.atoms ?? Decoration.none)
    ]
  })
}

/* ------------------------------------------------------------------ */
/* 行内装饰与行样式                                                    */
/* ------------------------------------------------------------------ */

interface InlineContext {
  ranges: Array<Range<Decoration>>
  lineFrom: number
  hideMarkers: boolean
  documentId: string | null
  loadRemote: boolean
  /** 非空选区的绝对位置；链接被选中时保留完整源码，便于拖选其中的地址部分 */
  selection: Array<{ from: number; to: number }>
}

function overlaps(masked: Array<[number, number]>, from: number, to: number): boolean {
  return masked.some(([start, end]) => from < end && to > start)
}

function addMark(
  context: InlineContext,
  from: number,
  to: number,
  className: string,
  attrs?: Record<string, string>
): void {
  if (to <= from) return
  context.ranges.push(
    Decoration.mark({ class: className, ...(attrs ? { attributes: attrs } : {}) }).range(
      context.lineFrom + from,
      context.lineFrom + to
    )
  )
}

function addHide(context: InlineContext, from: number, to: number): void {
  if (!context.hideMarkers || to <= from) return
  context.ranges.push(Decoration.replace({}).range(context.lineFrom + from, context.lineFrom + to))
}

function addWidget(context: InlineContext, from: number, to: number, widget: WidgetType): void {
  context.ranges.push(Decoration.replace({ widget }).range(context.lineFrom + from, context.lineFrom + to))
}

/**
 * 成对定界符的行内样式（粗体、斜体、删除线、高亮、上下标、下划线）。
 * 「阴影判定 + 遮蔽 + 定界符隐藏」只在这里写一份，新增一类语法只加一条调用。
 *
 * 判定只看定界符本身：强调语法允许嵌行内代码/公式（**不传 `start_date` 时返回全部**），
 * 若按整段求交，内层代码会把整条粗体顶掉，只剩裸露的 ** 与不加粗的文字。
 * 反引号里的 ** 依然安全——它的定界符本身就落在 code 的遮蔽区间内。
 */
function pairedSpan(
  context: InlineContext,
  masked: Array<[number, number]>,
  text: string,
  pattern: RegExp,
  className: string,
  open: number,
  close: number = open
): void {
  for (const match of text.matchAll(pattern)) {
    const start = match.index ?? 0
    const end = start + match[0].length
    if (overlaps(masked, start, start + open) || overlaps(masked, end - close, end)) continue
    masked.push([start, end])
    addMark(context, start + open, end - close, className)
    addHide(context, start, start + open)
    addHide(context, end - close, end)
  }
}

/** 行内语法：代码、公式、图片、链接、粗体、斜体、删除线 */
function inlineDecorations(text: string, context: InlineContext): void {
  const masked: Array<[number, number]> = []

  for (const match of text.matchAll(/`([^`\n]+)`/g)) {
    const start = match.index ?? 0
    const end = start + match[0].length
    masked.push([start, end])
    addMark(context, start + 1, end - 1, 'cm-md-inline-code')
    addHide(context, start, start + 1)
    addHide(context, end - 1, end)
  }

  for (const match of text.matchAll(/\$([^$\n]+)\$/g)) {
    const start = match.index ?? 0
    const end = start + match[0].length
    if (overlaps(masked, start, end)) continue
    masked.push([start, end])
    if (context.hideMarkers)
      addWidget(context, start, end, new MathWidget(match[1], false, context.lineFrom + start))
  }

  for (const match of text.matchAll(/!\[([^\]]*)\]\(([^)\s]+)(?:\s+"[^"]*")?\)/g)) {
    const start = match.index ?? 0
    const end = start + match[0].length
    if (overlaps(masked, start, end)) continue
    masked.push([start, end])
    if (!context.hideMarkers) continue
    addWidget(
      context,
      start,
      end,
      new ImageWidget({
        documentId: context.documentId,
        raw: match[2],
        alt: match[1],
        block: false,
        loadRemote: context.loadRemote,
        sourceFrom: context.lineFrom + start,
        sourceTo: context.lineFrom + end,
        altFrom: context.lineFrom + start + 2,
        altTo: context.lineFrom + start + 2 + match[1].length
      })
    )
  }

  for (const match of text.matchAll(/\[([^\]]+)\]\(([^)\s]+)(?:\s+"[^"]*")?\)/g)) {
    const start = match.index ?? 0
    const end = start + match[0].length
    if (overlaps(masked, start, end)) continue
    masked.push([start, end])
    addMark(context, start + 1, start + 1 + match[1].length, 'cm-md-link', { 'data-href': match[2] })
    // 链接被选中（如插入后默认选中地址、或拖选/双击选中的源码）时保留标记可见，
    // 否则 `](https://…)` 会被装饰层替换成空 span，既看不到也无法拖选地址文本。
    const linkFrom = context.lineFrom + start
    const linkTo = context.lineFrom + end
    const selected = context.selection.some(
      (range) => range.from < linkTo && range.to > linkFrom
    )
    if (!selected) {
      addHide(context, start, start + 1)
      addHide(context, start + 1 + match[1].length, end)
    }
  }

  // <https://…> 自动链接：与预览的 linkify 对齐，去掉尖括号只留蓝色链接文字
  for (const match of text.matchAll(/<((?:https?:\/\/|mailto:)[^\s>]+)>/g)) {
    const start = match.index ?? 0
    const end = start + match[0].length
    if (overlaps(masked, start, end)) continue
    masked.push([start, end])
    addMark(context, start + 1, end - 1, 'cm-md-link', { 'data-href': match[1] })
    if (context.hideMarkers) {
      addHide(context, start, start + 1)
      addHide(context, end - 1, end)
    }
  }

  // 裸链接（含 www.）同样按链接色显示，链接内已隐藏的 URL 不会被重复匹配
  for (const match of text.matchAll(/(?:https?:\/\/|www\.)[^\s<>"'`）)】]+/g)) {
    const start = match.index ?? 0
    const raw = match[0].replace(/[.,;:!?、。，；：！？]+$/, '')
    const end = start + raw.length
    if (overlaps(masked, start, end)) continue
    masked.push([start, end])
    const href = raw.startsWith('www.') ? `https://${raw}` : raw
    addMark(context, start, end, 'cm-md-link', { 'data-href': href })
  }

  pairedSpan(context, masked, text, /\*\*([^*\n]+)\*\*/g, 'cm-md-strong', 2)
  pairedSpan(context, masked, text, /__([^_\n]+)__/g, 'cm-md-strong', 2)
  pairedSpan(context, masked, text, /~~([^~\n]+)~~/g, 'cm-md-strike', 2)
  pairedSpan(context, masked, text, /==([^=\n]+)==/g, 'cm-md-mark', 2)
  pairedSpan(context, masked, text, /(?<![\\^])\^([^\^\n\s]+)\^/g, 'cm-md-sup', 1)
  pairedSpan(context, masked, text, /(?<!~)~([^~\n\s]+)~(?!~)/g, 'cm-md-sub', 1)

  if (context.hideMarkers) {
    for (const match of text.matchAll(/:([a-z0-9_+-]+):/g)) {
      const start = match.index ?? 0
      const end = start + match[0].length
      if (overlaps(masked, start, end)) continue
      const emoji = emojiFor(match[1])
      if (!emoji) continue
      masked.push([start, end])
      addWidget(context, start, end, new EmojiWidget(emoji))
    }
  }

  pairedSpan(context, masked, text, /<u>([^<\n]+)<\/u>/g, 'cm-md-underline', 3, 4)
  pairedSpan(context, masked, text, /(?<![*\w])\*([^*\n]+)\*(?![*])/g, 'cm-md-em', 1)
}

function splitRow(line: string): string[] {
  const cells: string[] = []
  let current = ''
  const trimmed = line.trim().replace(/^\|/, '').replace(/\|$/, '')
  for (let i = 0; i < trimmed.length; i += 1) {
    const char = trimmed[i]
    if (char === '\\' && trimmed[i + 1] === '|') {
      current += '|'
      i += 1
      continue
    }
    if (char === '|') {
      cells.push(current.trim())
      current = ''
      continue
    }
    current += char
  }
  cells.push(current.trim())
  return cells
}

/** 从 Markdown 表格行构造表头、对齐方式和数据行模型。 */
export function parseTableLines(lines: string[]): TableSpec {
  const rows = lines.map(splitRow)
  const divider = rows[1] ?? []
  const aligns = divider.map((cell) => {
    const left = cell.startsWith(':')
    const right = cell.endsWith(':')
    return left && right ? 'center' : right ? 'right' : 'left'
  })
  return {
    header: rows[0] ?? [],
    rows: rows.slice(2),
    aligns,
    sourcePos: 0,
    sourceEnd: 0
  }
}

function buildInlineDecorations(view: EditorView, options: LivePreviewOptions): DecorationSet {
  const state = view.state
  const doc = state.doc
  if (!view.visibleRanges.length) return Decoration.none
  const index = buildIndex(doc)
  const cursorLine = doc.lineAt(state.selection.main.head).number
  const firstVisible = doc.lineAt(view.visibleRanges[0].from).number
  const lastVisible = doc.lineAt(view.visibleRanges[view.visibleRanges.length - 1].to).number
  const ranges: Array<Range<Decoration>> = []
  const documentId = options.documentId()
  const loadRemote = options.loadRemoteImages()
  const locked = options.locked()
  // 存在非空选区时不把光标行回退成源码：拖选多段时行首标记（## / - / > ）反复显隐，
  // 会让行宽与换行位置在拖动过程中不断变化，高亮看起来就像"追不上"文字。
  const selecting = state.selection.ranges.some((range) => !range.empty)
  const selectedRanges = state.selection.ranges
    .filter((range) => !range.empty)
    .map((range) => ({ from: range.from, to: range.to }))

  const pushLine = (lineNo: number, className: string): void => {
    ranges.push(Decoration.line({ class: className }).range(doc.line(lineNo).from))
  }

  for (const block of index.blocks) {
    if (block.toLine < firstVisible - 1 || block.fromLine > lastVisible + 1) continue
    const blockIsWidget =
      ((block.type === 'table' || block.type === 'fence' || block.type === 'math' || block.type === 'hr') &&
        !shouldShowSource(state, block, locked)) ||
      (block.type === 'text' &&
        (IMAGE_ONLY.test(doc.line(block.fromLine).text) || isTocLine(doc.line(block.fromLine).text)) &&
        !shouldShowSource(state, block, locked))
    if (blockIsWidget) continue

    for (
      let lineNo = Math.max(block.fromLine, firstVisible - 1);
      lineNo <= Math.min(block.toLine, lastVisible + 1);
      lineNo += 1
    ) {
      const line = doc.line(lineNo)
      // 标题行上的光标停在行末（目录跳转、在行尾点一下）时仍按成稿显示：
      // 那是「准备接着往下写」的位置，不是要改 # 标记，此时摊开源码反而像出了故障。
      const headingCaretAtEnd =
        block.type === 'heading' &&
        lineNo === cursorLine &&
        state.selection.main.empty &&
        state.selection.main.head === line.to
      // 锁定后所有行都按成稿显示标记隐藏，不随光标位置回退
      const hideMarkers = locked || selecting || headingCaretAtEnd || lineNo !== cursorLine
      const context: InlineContext = {
        ranges,
        lineFrom: line.from,
        hideMarkers,
        documentId,
        loadRemote,
        selection: selectedRanges
      }

      switch (block.type) {
        case 'frontmatter':
          pushLine(lineNo, 'cm-md-frontmatter')
          continue
        case 'heading': {
          pushLine(lineNo, `cm-md-h${block.level ?? 1}`)
          if (hideMarkers && block.prefixLength) {
            ranges.push(
              Decoration.replace({}).range(line.from, Math.min(line.from + block.prefixLength, line.to))
            )
          }
          // 自定义标题 ID 只在源码中保留，成稿形态下隐藏
          const headingId = findHeadingId(line.text)
          if (hideMarkers && headingId) {
            ranges.push(Decoration.replace({}).range(line.from + headingId.index, line.to))
          }
          inlineDecorations(line.text, context)
          continue
        }
        case 'quote':
          pushLine(lineNo, 'cm-md-quote')
          if (hideMarkers && block.prefixLength) {
            ranges.push(
              Decoration.replace({}).range(line.from, Math.min(line.from + block.prefixLength, line.to))
            )
          }
          inlineDecorations(line.text, context)
          continue
        case 'list':
          pushLine(lineNo, block.ordered ? 'cm-md-list cm-md-ordered' : 'cm-md-list cm-md-bullet')
          if (hideMarkers && block.markerStart !== undefined && block.markerLength && !block.ordered) {
            ranges.push(
              Decoration.replace({}).range(
                block.markerStart,
                Math.min(block.markerStart + block.markerLength, line.to)
              )
            )
          }
          inlineDecorations(line.text, context)
          continue
        case 'task':
          if (block.markerPos !== undefined) {
            if (hideMarkers) {
              ranges.push(
                Decoration.replace({
                  widget: new TaskCheckboxWidget(Boolean(block.checked), block.markerPos, locked)
                }).range(block.markerPos, Math.min(block.markerPos + 3, line.to))
              )
              if (block.markerStart !== undefined && block.markerLength) {
                ranges.push(
                  Decoration.replace({}).range(
                    block.markerStart,
                    Math.min(block.markerStart + block.markerLength, line.to)
                  )
                )
              }
            } else {
              pushLine(lineNo, 'cm-md-list')
            }
          }
          inlineDecorations(line.text, context)
          continue
        case 'fence':
          pushLine(
            lineNo,
            `cm-md-code-line${lineNo === block.fromLine ? ' cm-md-code-first' : ''}${
              lineNo === block.toLine ? ' cm-md-code-last' : ''
            }`
          )
          continue
        case 'table':
          pushLine(lineNo, 'cm-md-table-source')
          continue
        case 'math':
          pushLine(lineNo, 'cm-md-code-line')
          continue
        case 'deflist': {
          const prefix = definitionPrefixLength(line.text)
          if (lineNo === block.fromLine) {
            pushLine(lineNo, 'cm-md-dt')
          } else if (prefix) {
            pushLine(lineNo, 'cm-md-dd')
            if (hideMarkers) addHide(context, 0, prefix)
          }
          inlineDecorations(line.text, context)
          continue
        }
        case 'hr':
          pushLine(lineNo, 'cm-md-hr-line')
          continue
        default:
          inlineDecorations(line.text, context)
      }
    }
  }

  return Decoration.set(ranges, true)
}

// Chromium can locate the text under the pointer even when wrapped inline decorations
// make CodeMirror's coordinate scan choose a different visual row of an ordered item.
function orderedListTextHit(view: EditorView, event: MouseEvent) {
  const line = (event.target as Element | null)?.closest('.cm-md-ordered')
  if (!line || !view.contentDOM.contains(line)) return null

  const range = view.dom.ownerDocument.caretRangeFromPoint(event.clientX, event.clientY)
  if (!range || range.startContainer.nodeType !== Node.TEXT_NODE || !line.contains(range.startContainer)) {
    return null
  }

  const pos = view.posAtDOM(range.startContainer, range.startOffset)
  const before = view.coordsAtPos(pos, -1)
  const after = view.coordsAtPos(pos, 1)
  if (after && event.clientY >= after.top && event.clientY <= after.bottom) {
    return { pos, assoc: 1 as const }
  }
  if (before && event.clientY >= before.top && event.clientY <= before.bottom) {
    return { pos, assoc: -1 as const }
  }
  return null
}

const orderedListMouseSelection = EditorView.mouseSelectionStyle.of((view, event) => {
  if (event.button !== 0 || event.detail !== 1 || event.shiftKey || event.ctrlKey || event.metaKey || event.altKey) {
    return null
  }
  const hit = orderedListTextHit(view, event)
  if (!hit || hit.pos === view.posAtCoords({ x: event.clientX, y: event.clientY })) return null

  let anchor = hit.pos
  return {
    get(current) {
      const { pos, assoc } = current === event
        ? { pos: anchor, assoc: hit.assoc }
        : orderedListTextHit(view, current) ?? view.posAndSideAtCoords({ x: current.clientX, y: current.clientY }, false)
      return EditorSelection.create([EditorSelection.range(anchor, pos, assoc)])
    },
    update(update) {
      if (update.docChanged) anchor = update.changes.mapPos(anchor)
    }
  }
})

/** 选区覆盖渲染态表格时给它加上选中态，避免表格被选区包含却没有任何视觉反馈 */
const selectedTableHighlight = ViewPlugin.fromClass(
  class {
    constructor(view: EditorView) {
      this.sync(view)
    }

    update(update: ViewUpdate): void {
      if (update.selectionSet || update.docChanged || update.viewportChanged) this.sync(update.view)
    }

    private sync(view: EditorView): void {
      const ranges = view.state.selection.ranges.filter((range) => range.from !== range.to)
      for (const element of view.contentDOM.querySelectorAll<HTMLElement>(
        '.cm-widget-table[data-table-from]'
      )) {
        const from = Number(element.dataset.tableFrom)
        const to = Number(element.dataset.tableTo)
        const selected = ranges.some((range) => range.from <= to && range.to >= from)
        element.classList.toggle('selected', selected)
      }
    }
  }
)

/** 主题或设置变化时重建行内装饰 */
export function livePreviewExtension(options: LivePreviewOptions) {
  const inlinePlugin = ViewPlugin.fromClass(
    class {
      decorations: DecorationSet
      readonly view: EditorView
      /** 组合结束补一次重建，把上屏文本的标记显示补齐 */
      private readonly onCompositionEnd = (): void => {
        this.view.dispatch({ effects: liveRefreshEffect.of(null) })
      }

      constructor(view: EditorView) {
        this.view = view
        this.decorations = buildInlineDecorations(view, options)
        view.dom.addEventListener('compositionend', this.onCompositionEnd)
      }

      update(update: ViewUpdate): void {
        // 输入法组合期间不重建装饰：替换光标周围的 DOM 会打断组合输入，让光标跳位。
        // 但装饰集合必须跟着文档映射：留用旧区间会让隐藏/替换范围相对新文本偏移，
        // 一旦跨过行首换行，CodeMirror 会抛
        // "Decorations that replace line breaks may not be specified via plugins"，
        // 视图 tile 树随之失效，表现为光标停在旧位置、后续输入写到别处。
        if (update.view.composing) {
          if (!update.docChanged) return
          if (update.startState.doc.lines !== update.state.doc.lines) {
            this.decorations = buildInlineDecorations(update.view, options)
            return
          }
          this.decorations = this.decorations.map(update.changes)
          return
        }
        if (
          update.docChanged ||
          update.selectionSet ||
          update.viewportChanged ||
          update.transactions.some((transaction) =>
            transaction.effects.some((effect) => effect.is(liveRefreshEffect))
          )
        ) {
          this.decorations = buildInlineDecorations(update.view, options)
        }
      }

      destroy(): void {
        this.view.dom.removeEventListener('compositionend', this.onCompositionEnd)
      }
    },
    { decorations: (plugin) => plugin.decorations }
  )
  return [blockDecorationField(options), inlinePlugin, orderedListMouseSelection, selectedTableHighlight]
}

/** 建立 Markdown 实时预览块的索引，供装饰构造定位源码范围。 */
export { buildIndex }
/** 描述实时预览块的类型、源码区间及渲染所需数据。 */
export type { LiveBlock }
