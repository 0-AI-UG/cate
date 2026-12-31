// The steps of each terminal's agent, from what its hooks say about its tool
// calls (`AgentToolUse`), the same for every CLI. A call is a step from its
// start to its end; one that goes on in the background is running until that
// ends; one the turn left behind was stopped. What a CLI reports twice, or
// late, changes nothing.
//
// The files a call edited (`editedPaths`) name its step; otherwise what its
// input says it worked on, a path in the checkout relative to it.

import { realpathSync } from 'node:fs'
import path from 'node:path'
import { previewTypeOf, toolDetail, toolName, toolOutput, toolSubject, type AgentStep, type AgentToolCall, type AgentToolUse } from '../contract'
import { callEdits } from './changes/callEdits'
import { editedPaths } from './changes/edits'

type Call = Pick<AgentToolCall, 'name' | 'input' | 'output' | 'cwd'>

/** What a call shows as, whatever became of it. */
export type AgentStepWords = Pick<AgentStep, 'tool' | 'subject' | 'description' | 'detail' | 'file' | 'edits'>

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
function previewOf(call: Call, cwd: string, edited: readonly string[]): string | undefined {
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

export function agentStepWords(call: Call, cwd: string | null): AgentStepWords {
  const checkout = cwd && canonical(cwd)
  const files = checkout ? editedPaths(checkout, call.name, call.input, call.output, call.cwd ?? checkout) : []
  const subject = toolSubject(files.length ? files.join(', ') : call.input)
  const edits = checkout ? callEdits(checkout, call.name, call.input, call.output, call.cwd ?? checkout) : []
  const file = checkout ? previewOf(call, checkout, files) : undefined
  return {
    tool: toolName(call.name),
    ...(subject ? { subject: checkout ? inCheckout(checkout, subject) : subject } : {}),
    ...(files.length || edits.length ? {} : toolDetail(call.name, call.input)),
    ...(file ? { file } : {}),
    ...(edits.length ? { edits } : {}),
  }
}

/** Ended calls kept to know a late report by. */
const MAX_ENDED = 300

interface OpenStep {
  step: AgentStep
  call: Call
  task?: string
}

interface TerminalSteps {
  /** By the agent that made the call and the CLI's id for it. */
  open: Map<string, OpenStep>
  ended: Map<string, OpenStep>
}

export interface AgentStepLog {
  /** What a hook said about a call of the terminal's agent, working in `cwd`. */
  use(terminalId: string, use: AgentToolUse, cwd: string | null): void
  /** Only `running` calls of the agent's own still run, each with whether it
   *  does so in the background. */
  settle(terminalId: string, running: ReadonlyMap<string, boolean>): void
  /** An agent it started ended, and what it had running. */
  settleSubagent(terminalId: string, subagentId: string): void
  /** The process is gone, or the terminal. */
  drop(terminalId: string): void
}

export function createAgentStepLog(onStep: (terminalId: string, step: AgentStep, subagentId?: string) => void, now: () => number = Date.now): AgentStepLog {
  const terminals = new Map<string, TerminalSteps>()
  const stepsOf = (terminalId: string): TerminalSteps => {
    const steps = terminals.get(terminalId) ?? { open: new Map(), ended: new Map() }
    terminals.set(terminalId, steps)
    return steps
  }
  const keyOf = (callId: string, subagentId = ''): string => `${subagentId}\0${callId}`
  const subagentOf = (key: string): string => key.slice(0, key.indexOf('\0'))
  const iso = (): string => new Date(now()).toISOString()
  const report = (terminalId: string, key: string, { step }: OpenStep): void => onStep(terminalId, step, subagentOf(key) || undefined)

  const end = (terminalId: string, key: string, open: OpenStep, change: Partial<AgentStep>, at = iso()): void => {
    const { open: running, ended } = stepsOf(terminalId)
    running.delete(key)
    open.step = { ...open.step, ...change, endedAt: open.step.endedAt ?? at }
    ended.set(key, open)
    if (ended.size > MAX_ENDED) ended.delete(ended.keys().next().value!)
    report(terminalId, key, open)
  }
  const stopWhere = (terminalId: string, stops: (key: string, callId: string) => boolean): void => {
    for (const [key, open] of [...terminals.get(terminalId)?.open ?? []]) {
      if (stops(key, open.step.id)) end(terminalId, key, open, { state: 'stopped' })
    }
  }

  return {
    use(terminalId, use, cwd) {
      const { open, ended } = stepsOf(terminalId)
      const byTask = use.callId === undefined ? [...open].find(([, { task }]) => task === use.task) : undefined
      const key = use.callId === undefined ? byTask?.[0] : keyOf(use.callId, use.subagentId)
      if (key === undefined) return
      let entry = open.get(key)
      const late = entry ? undefined : ended.get(key)
      if (use.phase === 'start' ? entry : !entry && !late && !use.name) return
      // An id again: some providers count their calls from the start each turn.
      if (late && use.phase === 'start') ended.delete(key)
      else if (late) {
        // Its end again: what this one knows more (how a command exited).
        if (use.phase !== 'end') return
        const output = late.step.edits && !use.failed ? undefined : toolOutput(use.output)
        const state = use.failed ? 'failed' : late.step.state === 'stopped' ? 'done' : late.step.state
        if (state === late.step.state && (!output || output === late.step.output)) return
        if (use.failed) delete late.step.edits
        end(terminalId, key, late, { state, ...(output ? { output } : {}) })
        return
      }
      const call: Call = {
        name: use.name ?? entry!.call.name, input: use.input ?? entry?.call.input,
        output: use.result ?? entry?.call.output, cwd: use.cwd ?? entry?.call.cwd,
      }
      entry = {
        call,
        ...(use.task ?? entry?.task ? { task: use.task ?? entry?.task } : {}),
        step: { ...entry?.step, id: use.callId ?? entry!.step.id, ...agentStepWords(call, cwd), state: 'running', at: entry?.step.at ?? use.at ?? use.toldAt ?? iso(),
          ...(use.phase === 'background' ? { background: true as const } : {}) },
      }
      if (use.phase === 'end') {
        // One that failed changed nothing; of one that was made, its lines say all.
        if (use.failed) delete entry.step.edits
        const output = entry.step.edits ? undefined : toolOutput(use.output)
        end(terminalId, key, entry, { state: use.failed ? 'failed' : 'done', ...(output ? { output } : {}) }, use.toldAt)
        return
      }
      open.set(key, entry)
      report(terminalId, key, entry)
    },
    settle(terminalId, running) {
      stopWhere(terminalId, (key, callId) => !subagentOf(key) && !running.has(callId))
      for (const [key, entry] of terminals.get(terminalId)?.open ?? []) {
        if (subagentOf(key) || entry.step.background || !running.get(entry.step.id)) continue
        entry.step = { ...entry.step, background: true }
        report(terminalId, key, entry)
      }
    },
    settleSubagent(terminalId, subagentId) {
      stopWhere(terminalId, (key) => subagentOf(key) === subagentId)
    },
    drop(terminalId) {
      stopWhere(terminalId, () => true)
      terminals.delete(terminalId)
    },
  }
}
