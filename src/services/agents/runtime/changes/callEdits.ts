import path from 'node:path'
import { toolName, type AgentFileEdit } from '../../contract'
import { object, relativeFile, string } from './edits'

/** What the edits of one step hold together, for a chat to show. */
const MAX_DIFF = 4_000
const MAX_LINE = 400
const CONTEXT = 3

const linesOf = (text: string): string[] => {
  const lines = text.replace(/\r\n?/g, '\n').split('\n')
  if (lines.at(-1) === '') lines.pop()
  return lines
}

/** The changed lines of a replaced text, with a few that stayed around them. */
function replaced(before: string, after: string): string[] {
  const old = linesOf(before), now = linesOf(after)
  const shared = Math.min(old.length, now.length)
  let head = 0
  while (head < shared && old[head] === now[head]) head++
  let tail = 0
  while (tail < shared - head && old[old.length - 1 - tail] === now[now.length - 1 - tail]) tail++
  return [
    ...old.slice(Math.max(0, head - CONTEXT), head).map((line) => ` ${line}`),
    ...old.slice(head, old.length - tail).map((line) => `-${line}`),
    ...now.slice(head, now.length - tail).map((line) => `+${line}`),
    ...old.slice(old.length - tail, old.length - tail + CONTEXT).map((line) => ` ${line}`),
  ]
}

const hunkLines = (text: string): string[] => linesOf(text).filter((line) => /^(?:[-+ ]|@@)/.test(line))

/** The edits of a `*** Begin Patch` text, by file. */
const patched = (patch: string): Array<[string, string[]]> =>
  patch.split(/^(?=\*\*\* (?:Add|Update|Delete) File: )/m).flatMap((section): Array<[string, string[]]> => {
    const file = section.match(/^\*\*\* (?:Add|Update|Delete) File: (.+)$/m)?.[1]
    if (!file) return []
    const target = section.match(/^\*\*\* Move to: (.+)$/m)?.[1] ?? file
    return [[target.trim(), hunkLines(section)]]
  })

/** The edits of Codex's server: a new or deleted file's text, else a diff. */
const reported = (change: Record<string, unknown>): Array<[string, string[]]> => {
  const file = string(change.path), diff = string(change.diff) ?? ''
  const { type, move_path: target } = object(change.kind)
  if (!file) return []
  return [[string(target) ?? file, type === 'add' || type === 'delete' ? linesOf(diff).map((line) => `${type === 'add' ? '+' : '-'}${line}`) : hunkLines(diff.slice(Math.max(0, diff.search(/^@@/m))))]]
}

/** What an edit tool's call changes, by file, from each CLI's way of saying
 *  it: its input as it starts, and what it reports of the file once done. What
 *  a shell command writes is not in its call. */
export function callEdits(cwd: string, name: string, inputValue: unknown, outputValue?: unknown, executionCwd = cwd): AgentFileEdit[] {
  if (typeof inputValue === 'string' && inputValue.trim().startsWith('{')) {
    try { inputValue = JSON.parse(inputValue) } catch { /* not JSON tool input */ }
  }
  const tool = toolName(name)
  if (tool !== 'Edit' && tool !== 'Write') return []
  const input = object(inputValue), output = object(outputValue)
  const patch = [inputValue, input.command, input.patchText, input.patch, input.input].map(string).find((text) => text?.includes('*** Begin Patch'))
  const files = patch ? patched(patch) : Array.isArray(input.changes) ? input.changes.map(object).flatMap(reported) : []
  const file = string(input.file_path) ?? string(input.filePath) ?? string(input.path)
  if (!patch && file) {
    const hunks = Array.isArray(output.structuredPatch) ? output.structuredPatch.map(object) : []
    const diff = string(output.diff)
    const content = string(input.content)
    if (hunks.length) {
      files.push([file, hunks.flatMap((hunk) => [
        `@@ -${hunk.oldStart},${hunk.oldLines} +${hunk.newStart},${hunk.newLines} @@`,
        ...(Array.isArray(hunk.lines) ? hunk.lines.filter((line): line is string => typeof line === 'string') : []),
      ])])
    } else if (diff && /^@@ /m.test(diff)) files.push([file, hunkLines(diff.slice(diff.search(/^@@ /m)))])
    else if (content !== undefined) files.push([file, linesOf(content).map((line) => `+${line}`)])
    else {
      const edits = (Array.isArray(input.edits) ? input.edits : [input]).map(object).flatMap((edit) => {
        const before = string(edit.old_string) ?? string(edit.oldString) ?? string(edit.oldText)
        const after = string(edit.new_string) ?? string(edit.newString) ?? string(edit.newText)
        return before === undefined || after === undefined ? [] : [replaced(before, after)]
      })
      if (edits.length) files.push([file, edits.flatMap((lines) => edits.length > 1 ? ['@@', ...lines] : lines)])
    }
  }
  let left = MAX_DIFF
  return files.map(([name, lines]) => {
    const shown: string[] = []
    for (const line of lines) {
      const text = line.length > MAX_LINE ? `${line.slice(0, MAX_LINE - 1)}…` : line
      if (text.length + 1 > left) break
      left -= text.length + 1
      shown.push(text)
    }
    const absolute = path.resolve(executionCwd, name)
    return {
      path: relativeFile(cwd, absolute) ?? absolute,
      additions: lines.filter((line) => line.startsWith('+')).length,
      deletions: lines.filter((line) => line.startsWith('-')).length,
      diff: shown.join('\n'),
      ...(shown.length < lines.length ? { cut: true as const } : {}),
    }
  })
}
