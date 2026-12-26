// A screen seen at another width: its logical lines wrapped again, styles and
// cursor carried along. What a program that only prints and moves within its
// own line (a shell, a build, a REPL) would have left in a terminal that wide,
// so nothing has to resize the PTY for it.

import type { IBuffer, IBufferCell } from '@xterm/headless'

export interface Rows {
  /** One string per row, styled; each leaves the default style behind. */
  rows: string[]
  /** Within `rows`. */
  cursor: { row: number; col: number }
}

interface Cell {
  chars: string
  width: number
  style: string
}

const BLANK: Cell = { chars: ' ', width: 1, style: '' }

function colour(base: 30 | 40, isRgb: boolean, isPalette: boolean, value: number): string[] {
  if (isRgb) return [`${base + 8};2;${(value >> 16) & 255};${(value >> 8) & 255};${value & 255}`]
  return isPalette ? [`${base + 8};5;${value}`] : []
}

function styleOf(cell: IBufferCell): string {
  if (cell.isAttributeDefault()) return ''
  const codes: string[] = []
  if (cell.isBold()) codes.push('1')
  if (cell.isDim()) codes.push('2')
  if (cell.isItalic()) codes.push('3')
  if (cell.isUnderline()) codes.push('4')
  if (cell.isBlink()) codes.push('5')
  if (cell.isInverse()) codes.push('7')
  if (cell.isInvisible()) codes.push('8')
  if (cell.isStrikethrough()) codes.push('9')
  codes.push(...colour(30, !!cell.isFgRGB(), !!cell.isFgPalette(), cell.getFgColor()))
  codes.push(...colour(40, !!cell.isBgRGB(), !!cell.isBgPalette(), cell.getBgColor()))
  return codes.join(';')
}

/** The cells of one row of the buffer, a wide character once. */
function cellsOf(buffer: IBuffer, y: number): Cell[] {
  const line = buffer.getLine(y)
  const cells: Cell[] = []
  if (!line) return cells
  const scratch = buffer.getNullCell()
  for (let x = 0; x < line.length; x++) {
    const cell = line.getCell(x, scratch)
    if (!cell || cell.getWidth() === 0) continue
    cells.push({ chars: cell.getChars() || ' ', width: cell.getWidth(), style: styleOf(cell) })
  }
  return cells
}

function rowText(cells: Cell[]): string {
  let end = cells.length
  while (end > 0 && cells[end - 1].chars === ' ' && cells[end - 1].style === '') end--
  let text = ''
  let style = ''
  for (const cell of cells.slice(0, end)) {
    if (cell.style !== style) {
      text += cell.style ? `\x1b[0;${cell.style}m` : '\x1b[0m'
      style = cell.style
    }
    text += cell.chars
  }
  return style ? `${text}\x1b[0m` : text
}

/** One row as it looks, however it was written. */
export function styledRow(buffer: IBuffer, y: number): string {
  return rowText(cellsOf(buffer, y))
}

/** The last `maxRows` rows of `buffer` wrapped to `cols`; the alternate
 *  buffer has no scrollback, so it is its screen. */
export function rewrap(buffer: IBuffer, cols: number, maxRows: number): Rows {
  const cursorY = buffer.baseY + buffer.cursorY
  const out: string[] = []
  let cursor = { fromEnd: 0, col: 0 }
  let last = buffer.length - 1
  while (last > cursorY && !buffer.getLine(last)?.translateToString(true)) last--
  for (let end = last; end >= 0 && out.length < maxRows; ) {
    let start = end
    while (start > 0 && buffer.getLine(start)?.isWrapped) start--
    const cells: Cell[] = []
    // The cursor's cell in the logical line.
    let at = -1
    for (let y = start; y <= end; y++) {
      const offset = cells.length
      const row = cellsOf(buffer, y)
      if (y === end) {
        let length = row.length
        while (length > 0 && row[length - 1].chars === ' ' && row[length - 1].style === '') length--
        if (y === cursorY) length = Math.max(length, Math.min(buffer.cursorX, row.length))
        row.length = length
      }
      cells.push(...row)
      if (y === cursorY) {
        let column = 0
        let index = 0
        while (index < row.length && column < buffer.cursorX) column += row[index++].width
        at = offset + index
        while (cells.length < at) cells.push(BLANK)
      }
    }
    const rows: string[] = []
    let row: Cell[] = []
    let width = 0
    let cursorAt: { row: number; col: number } | null = null
    for (let i = 0; i <= cells.length; i++) {
      const cell = cells[i]
      if (cell && width + cell.width > cols && row.length) {
        rows.push(rowText(row))
        row = []
        width = 0
      }
      if (i === at) {
        if (width >= cols) {
          rows.push(rowText(row))
          row = []
          width = 0
        }
        cursorAt = { row: rows.length, col: width }
      }
      if (!cell) break
      row.push(cell)
      width += cell.width
    }
    if (row.length || rows.length === 0 || (cursorAt && cursorAt.row === rows.length)) rows.push(rowText(row))
    if (cursorAt) cursor = { fromEnd: out.length + rows.length - 1 - cursorAt.row, col: cursorAt.col }
    out.unshift(...rows)
    end = start - 1
  }
  const rows = out.slice(Math.max(0, out.length - maxRows))
  return { rows, cursor: { row: Math.max(0, rows.length - 1 - cursor.fromEnd), col: cursor.col } }
}

/** What a terminal of `height` rows showing `previous` is written to show
 *  `next`: only the changed rows while they are still on its screen, else
 *  everything anew. `modes` comes first in the latter. */
export function rowsUpdate(previous: string[] | null, next: Rows, height: number, modes: string): string {
  const { rows, cursor } = next
  const top = Math.max(0, rows.length - height)
  const place = `\x1b[${Math.max(1, cursor.row - top + 1)};${cursor.col + 1}H`
  if (previous) {
    let changed = 0
    while (changed < previous.length && changed < rows.length && previous[changed] === rows[changed]) changed++
    changed = Math.max(0, Math.min(changed, previous.length - 1, rows.length - 1))
    const previousTop = Math.max(0, previous.length - height)
    if (changed >= previousTop && top >= previousTop) {
      return `${modes}\x1b[${changed - previousTop + 1};1H\x1b[J${rows.slice(changed).join('\r\n')}${place}`
    }
  }
  return `\x1bc${modes}${rows.join('\r\n')}${place}`
}
