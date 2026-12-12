// Formats dropped files as text pasted at the terminal prompt. A search-line
// drag carries a line number, rendered as path:line (a VS Code-style
// reference). The paths are the workspace's own (see `dropFilesInto`).

import { shQuote } from '@runtime/daemon/contract'

export interface DroppedRef {
  path: string
  /** 1-based line for a search-line drag; omitted for plain file drags. */
  line?: number
}

/** Shell-escape a single path (or path:line) for safe pasting; a plain one
 *  stays readable as it is. */
function shellEscape(p: string): string {
  return /^[a-zA-Z0-9_./:@~=-]+$/.test(p) ? p : shQuote(p)
}

/** Join dropped refs into a space-separated, shell-escaped string. */
export function formatTerminalPaste(refs: DroppedRef[]): string {
  return refs
    .map((r) => shellEscape(r.line ? `${r.path}:${r.line}` : r.path))
    .join(' ')
}
