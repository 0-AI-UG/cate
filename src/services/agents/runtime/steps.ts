// The step a reported tool call shows as in its agent's chat: the files it
// edited (`editedPaths`) name
// it; otherwise what its input says it worked on (`agentStep`), a path in
// the checkout relative to it.

import { realpathSync } from 'node:fs'
import path from 'node:path'
import { agentStep, previewTypeOf, type AgentStep, type AgentToolCall } from '../contract'
import { editedPaths } from './changes/edits'

const canonical = (dir: string): string => {
  try { return realpathSync.native(dir) } catch { return dir }
}

/** `subject` relative to `cwd` when it is a path inside it. */
function inCheckout(cwd: string, subject: string): string {
  if (!path.isAbsolute(subject)) return subject
  const relative = path.relative(cwd, path.join(canonical(path.dirname(subject)), path.basename(subject)))
  return relative && !relative.startsWith('..') && !path.isAbsolute(relative) ? relative.replace(/\\/g, '/') : subject
}

/** The file a tool call worked on that a chat previews: one it edited, or an
 *  image its input names (a text it only read is no result to show). */
function previewOf(call: AgentToolCall, cwd: string, edited: readonly string[]): string | undefined {
  const made = edited.find((file) => previewTypeOf(file))
  if (made) return path.resolve(cwd, made)
  const input = call.input as Record<string, unknown> | null
  if (!input || typeof input !== 'object') return undefined
  for (const field of ['file_path', 'filePath', 'path', 'absolute_path']) {
    const value = input[field]
    if (typeof value === 'string' && previewTypeOf(value)?.startsWith('image/')) return path.resolve(call.cwd ?? cwd, value)
  }
  return undefined
}

export function agentStepOf(call: AgentToolCall, cwd: string | null, at = new Date().toISOString()): AgentStep {
  if (!cwd) return agentStep(call, at)
  const checkout = canonical(cwd)
  const files = editedPaths(checkout, call.name, call.input, call.output, call.cwd ?? checkout)
  const step = agentStep(call, at, files)
  const file = previewOf(call, checkout, files)
  return {
    ...step,
    ...(step.subject ? { subject: inCheckout(checkout, step.subject) } : {}),
    ...(file ? { file } : {}),
  }
}
