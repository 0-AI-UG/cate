// Writing a note: a list goes on with its next line.

/** What Enter types after `before`, the text up to the caret, in a list: the
 *  next item's mark. `end` on an item left empty, which ends the list; null
 *  outside one. */
export function continueList(before: string): { insert: string } | { end: number } | null {
  const line = before.slice(before.lastIndexOf('\n') + 1)
  const match = /^(\s*)([-*]|(\d+)\.) (.*)$/.exec(line)
  if (!match) return null
  const [, indent, mark, number, text] = match
  if (!text.trim()) return { end: line.length }
  return { insert: `\n${indent}${number ? `${Number(number) + 1}.` : mark} ` }
}
