/**
 * 富文本剪贴板：选中渲染态表格时生成带内联样式的 HTML，
 * 并把剪贴板里的 HTML 表格转换回 Markdown 表格，保证复制粘贴保留原样式。
 */
import type { Text } from '@codemirror/state'
import { serializeTable, type TableAlign } from '@shared/markdown/table'
import { renderMarkdown, type RenderEnv } from '../lib/markdown'
import { buildIndex } from './livePreview'

/** 选区覆盖表格块时把范围扩到整块，避免复制到半张表。 */
export function expandSelectionOverTables(
  doc: Text,
  from: number,
  to: number
): { from: number; to: number; hasTable: boolean } {
  if (from === to) return { from, to, hasTable: false }
  let start = from
  let end = to
  let hasTable = false
  for (const block of buildIndex(doc).blocks) {
    if (block.type !== 'table') continue
    const blockFrom = doc.line(block.fromLine).from
    const blockTo = doc.line(block.toLine).to
    if (start <= blockTo && end >= blockFrom) {
      hasTable = true
      start = Math.min(start, blockFrom)
      end = Math.max(end, blockTo)
    }
  }
  return { from: start, to: end, hasTable }
}

function resolveCssColor(expression: string, property: 'color' | 'backgroundColor' = 'color'): string {
  const probe = document.createElement('span')
  probe.style.position = 'fixed'
  probe.style.left = '-9999px'
  probe.style.top = '0'
  probe.style.visibility = 'hidden'
  probe.style.pointerEvents = 'none'
  probe.style[property] = expression
  document.body.appendChild(probe)
  const value = getComputedStyle(probe)[property] || expression
  probe.remove()
  return value
}

function parseRgb(value: string): [number, number, number] | null {
  const match = /rgba?\(\s*(\d+)[,\s]+(\d+)[,\s]+(\d+)/i.exec(value)
  if (!match) return null
  return [Number(match[1]), Number(match[2]), Number(match[3])]
}

/** 按比例混合两个 rgb 颜色，避免把 color-mix() 写进剪贴板导致外部编辑器不识别 */
function mixRgb(base: string, other: string, ratio: number): string {
  const a = parseRgb(base)
  const b = parseRgb(other)
  if (!a || !b) return base
  const mixed = a.map((value, index) => Math.round(value * ratio + b[index] * (1 - ratio)))
  return `rgb(${mixed[0]}, ${mixed[1]}, ${mixed[2]})`
}

/** 给表格写入与实时渲染一致的内联样式，粘贴到 Word / WPS 等富文本编辑器仍保留原样式 */
export function inlineTableStyles(root: ParentNode): void {
  const tables = [...root.querySelectorAll<HTMLTableElement>('table')]
  if (!tables.length) return
  const line = resolveCssColor('var(--line)')
  const page = resolveCssColor('var(--page)', 'backgroundColor')
  const side = resolveCssColor('var(--side)', 'backgroundColor')
  const text = resolveCssColor('var(--text)')
  const muted = resolveCssColor('var(--muted)')
  const headText = mixRgb(text, muted, 0.78)
  const uiFont =
    getComputedStyle(document.documentElement).getPropertyValue('--ui-font').trim() ||
    "'Segoe UI', 'Microsoft YaHei', system-ui, sans-serif"
  for (const table of tables) {
    table.style.borderCollapse = 'collapse'
    table.style.width = '100%'
    table.style.border = `1px solid ${line}`
    table.style.borderRadius = '8px'
    table.style.backgroundColor = page
    table.style.color = text
    table.style.font = `12px/1.6 ${uiFont}`
    table.style.margin = '10px 0'
    const rows = [...table.querySelectorAll('tr')]
    rows.forEach((row, rowIndex) => {
      const cells = [...row.querySelectorAll<HTMLTableCellElement>('th, td')]
      for (const cell of cells) {
        const isHead = cell.tagName === 'TH'
        const align = cell.style.textAlign || cell.getAttribute('align') || 'left'
        cell.style.padding = '8px 12px'
        cell.style.textAlign = align
        cell.style.minWidth = '90px'
        cell.style.height = '30px'
        cell.style.verticalAlign = 'middle'
        cell.style.borderBottom = rowIndex === rows.length - 1 ? '0' : `1px solid ${line}`
        if (isHead) {
          cell.style.backgroundColor = side
          cell.style.color = headText
          cell.style.fontWeight = '500'
        }
      }
    })
  }
}

/** 把选中的 Markdown 渲染成可粘贴的富文本 HTML（表格带内联样式），纯文本仍保留 Markdown 源码 */
export function buildRichCopy(markdown: string, env: RenderEnv): { html: string; text: string } {
  const holder = document.createElement('div')
  holder.innerHTML = renderMarkdown(markdown, env)
  inlineTableStyles(holder)
  return { html: holder.innerHTML, text: markdown }
}

function cellText(cell: Element): string {
  const clone = cell.cloneNode(true) as HTMLElement
  clone.querySelectorAll('br').forEach((br) => br.replaceWith('\n'))
  return (clone.textContent ?? '')
    .replace(/\u00a0/g, ' ')
    .replace(/[ \t]+/g, ' ')
    .replace(/\s*\n\s*/g, '\n')
    .trim()
}

function cellAlign(cell: Element): TableAlign {
  const value = ((cell as HTMLElement).style?.textAlign || cell.getAttribute('align') || '').toLowerCase()
  if (value === 'center') return 'center'
  if (value === 'right') return 'right'
  return 'left'
}

/**
 * 剪贴板 HTML 只有表格时转换成 Markdown 表格；若还夹带段落等文字则返回 null，
 * 交给纯文本路径保留完整内容，避免丢字。
 */
export function htmlTablesToMarkdown(html: string): string | null {
  if (!html || !/<table[\s>]/i.test(html)) return null
  const doc = new DOMParser().parseFromString(html, 'text/html')
  const tables = [...doc.querySelectorAll('table')]
  if (!tables.length) return null
  const outside = doc.body.cloneNode(true) as HTMLElement
  outside.querySelectorAll('table').forEach((table) => table.remove())
  if ((outside.textContent ?? '').replace(/\u00a0/g, ' ').trim()) return null
  const blocks: string[] = []
  for (const table of tables) {
    const rowElements = [...table.querySelectorAll('tr')]
    if (!rowElements.length) continue
    const firstCells = [...rowElements[0].querySelectorAll('th, td')]
    if (!firstCells.length) continue
    const header = firstCells.map(cellText)
    const aligns = firstCells.map(cellAlign)
    const rows = rowElements
      .slice(1)
      .map((row) => [...row.querySelectorAll('th, td')].map(cellText))
      .filter((cells) => cells.length > 0)
    blocks.push(serializeTable(header, rows, aligns))
  }
  return blocks.length ? blocks.join('\n\n') : null
}

/** 判断一段纯文本是否是完整的 Markdown 表格（用于粘贴时按块插入并立即渲染）。 */
export function isMarkdownTableSource(text: string): boolean {
  const lines = text.trim().split(/\r?\n/)
  if (lines.length < 2 || !lines[0].includes('|')) return false
  const divider = lines[1].trim()
  return /^[\s|:-]+$/.test(divider) && divider.includes('|') && divider.includes('-')
}
