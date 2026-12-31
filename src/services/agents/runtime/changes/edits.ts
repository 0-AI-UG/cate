import path from 'node:path'
import { realpathSync } from 'node:fs'
import type { AgentChangedFile } from '../../contract'
import { parseReviewPatch } from '@workspace/repository/contract'

export const object = (value: unknown): Record<string, unknown> =>
  value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {}
export const string = (value: unknown): string | undefined => typeof value === 'string' ? value : undefined

export function relativeFile(cwd: string, value: unknown): string | undefined {
  if (typeof value !== 'string' || !value || value.includes('\0')) return
  let resolved = value
  if (path.isAbsolute(resolved)) {
    try { resolved = path.join(realpathSync.native(path.dirname(resolved)), path.basename(resolved)) } catch { /* deleted parent */ }
  }
  const relative = path.isAbsolute(resolved) ? path.relative(cwd, resolved) : resolved
  const normalized = path.normalize(relative).replace(/\\/g, '/')
  if (!normalized || normalized === '.' || normalized === '..' || normalized.startsWith('../') || path.isAbsolute(normalized)) return
  return normalized
}

/** Git quotes paths using C escapes, including octal UTF-8 bytes (not JSON). */
function unquoteGitPath(value: string): string {
  if (!value.startsWith('"')) return value
  if (!value.endsWith('"')) return ''
  const chunks: Buffer[] = []
  const escaped: Record<string, string> = { a: '\x07', b: '\b', t: '\t', n: '\n', v: '\v', f: '\f', r: '\r', '\\': '\\', '"': '"' }
  const body = value.slice(1, -1)
  for (let index = 0; index < body.length;) {
    if (body[index] !== '\\') {
      const next = body.indexOf('\\', index)
      const end = next < 0 ? body.length : next
      chunks.push(Buffer.from(body.slice(index, end)))
      index = end
      continue
    }
    const octal = body.slice(index + 1).match(/^[0-7]{1,3}/)?.[0]
    if (octal) {
      chunks.push(Buffer.from([Number.parseInt(octal, 8)]))
      index += octal.length + 1
    } else {
      const character = escaped[body[index + 1]]
      if (character === undefined) return ''
      chunks.push(Buffer.from(character))
      index += 2
    }
  }
  return Buffer.concat(chunks).toString('utf8')
}

export function filesFromPatch(cwd: string, patch: string): AgentChangedFile[] {
  const sections = patch.split(/(?=^diff --git )/m).filter((section) => section.startsWith('diff --git '))
  return sections.flatMap((section) => {
    const header = section.match(/^diff --git (".*?"|a\/.*?) (".*?"|b\/.*?)$/m)
    const target = section.match(/^\+\+\+ (.+)$/m)?.[1]?.split('\t')[0]
    const source = section.match(/^--- (.+)$/m)?.[1]?.split('\t')[0]
    const rawPath = target && target !== '/dev/null' ? target : source && source !== '/dev/null' ? source : header?.[2]
    const filePath = relativeFile(cwd, unquoteGitPath(rawPath ?? '').replace(/^[ab]\//, ''))
    if (!filePath) return []
    const hunks = parseReviewPatch(section)
    const lines = hunks.flatMap((hunk) => hunk.lines)
    const file: AgentChangedFile = { path: filePath, hunks, coverage: hunks.length && !/^Binary files /m.test(section) ? 'patch' : 'unavailable', patch: section,
      additions: lines.filter((line) => line.kind === 'add').length,
      deletions: lines.filter((line) => line.kind === 'delete').length }
    const oldPath = relativeFile(cwd, unquoteGitPath(source ?? header?.[1] ?? '').replace(/^a\//, ''))
    if (oldPath && oldPath !== filePath) file.oldPath = oldPath
    return [file]
  })
}

/** The checkout files a completed tool call says it edited, from each CLI's
 *  way of reporting one. They name the call's step; what it really changed
 *  is the snapshot's to tell. */
export function editedPaths(cwd: string, toolName: string, inputValue: unknown, outputValue?: unknown, executionCwd = cwd): string[] {
  const toolPaths = (values: unknown[]) => values.flatMap((value) =>
    relativeFile(cwd, typeof value === 'string' && value ? path.resolve(executionCwd, value) : value) ?? [])
  if (typeof inputValue === 'string' && inputValue.trim().startsWith('{')) {
    try { inputValue = JSON.parse(inputValue) } catch { /* not JSON tool input */ }
  }
  const input = object(inputValue)
  const output = object(outputValue)
  // ACP providers report before/after content as typed diffs.
  const content = Array.isArray(output.content) ? output.content : Array.isArray(input.content) ? input.content : []
  const diffed = toolPaths(content.map(object).filter((diff) => diff.type === 'diff' && typeof diff.newText === 'string').map((diff) => diff.path))
  if (diffed.length) return diffed
  const patch = string(output.diff) ?? string(output.patch) ?? string(input.patch) ?? string(input.patchText)
    ?? (toolName === 'apply_patch' ? string(input.command) : undefined)
    ?? (typeof inputValue === 'string' && inputValue.includes('*** Begin Patch') ? inputValue : undefined)
  if (patch?.includes('diff --git ')) return filesFromPatch(cwd, patch).map((file) => file.path)
  if (patch?.includes('*** Begin Patch')) {
    return toolPaths(patch.split(/(?=^\*\*\* (?:Add|Update|Delete) File: )/m).map((section) =>
      section.match(/^\*\*\* Move to: (.+)$/m)?.[1] ?? section.match(/^\*\*\* (?:Add|Update|Delete) File: (.+)$/m)?.[1]))
  }
  // Codex app-server fileChange items carry a path per file.
  if (Array.isArray(input.changes)) return toolPaths(input.changes.map(object).map(({ path: file, kind }) => object(kind).move_path ?? file))
  if (!/edit|write|patch|replace|create|delete|remove|move|str_replace/i.test(toolName)) return []
  return toolPaths([input.file_path ?? input.filePath ?? input.path ?? output.filePath])
}
