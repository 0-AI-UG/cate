// What the live stories (mixedInterruptions.itest.ts, hardTimes.itest.ts) share:
// a model that does what a prompt's mark says, and what must agree everywhere.

import { expect, vi } from 'vitest'
import type { AgentId, AgentPhase } from '../../contract'
import type { MockHookReply } from './hookMockProvider'
import type { ChatSession } from './liveChatFixture'

export const LONG = 'sleep 100'
export const TOOL: Record<AgentId, string> = { 'claude-code': 'Bash', codex: 'exec_command', opencode: 'bash', pi: 'bash' }
export const shell = (agentId: AgentId, command: string, asks = false): MockHookReply => ({ type: 'tool', name: TOOL[agentId], arguments: {
  'claude-code': { command, description: 'Work' },
  codex: { cmd: command, yield_time_ms: 30_000, ...(asks ? { sandbox_permissions: 'require_escalated', justification: 'Run it?' } : {}) },
  opencode: { command, description: 'Work' },
  pi: { command },
}[agentId] })

/** The model does what `plan` says for the last prompt's mark, the first time;
 *  otherwise it answers it. */
export const model = (agentId: AgentId, plan: Record<string, MockHookReply>) => {
  const done = new Set<string>()
  return (request: string): MockHookReply | undefined => {
    // A conversation cleared or compacted has none of its first prompt.
    const last = request.match(/CATE_(?:STATE|[A-Z]\d)/g)?.at(-1)
    if (!last || !request.includes(`"${TOOL[agentId]}"`)) return undefined
    if (plan[last] && !done.has(last)) { done.add(last); return { ...plan[last], ...(plan[last].type === 'tool' ? { id: `call_${last}` } : {}) } as MockHookReply }
    return { type: 'text', text: `answered ${last}` }
  }
}
export const said = (session: ChatSession) => session.chat.chat().items.flatMap((item) => item.kind === 'prompt' ? [item.text.trim()] : [])
export const idle = { status: 'waitingForInput', turn: null, ask: null, canReceivePrompt: true, queued: [], failed: [] }
export const working = { status: 'running', canReceivePrompt: false }
export const asking = (file: string) => ({ status: 'waitingForInput', canReceivePrompt: false, now: { kind: 'asking' }, ask: { request: `touch ${file}` } })
/** The chat, threads and `cate agent list` say the same. */
export const everywhere = async (session: ChatSession, chat: object, phase: AgentPhase, onScreen?: string | RegExp) => {
  await session.shows(chat, onScreen)
  await vi.waitFor(async () => {
    expect(session.chat.phase(), JSON.stringify({ ...session.chat.chat(), items: undefined })).toBe(phase)
    const listed = await session.chat.listed()
    expect(listed?.canReceivePrompt).toBe('canReceivePrompt' in chat && chat.canReceivePrompt)
    expect(listed?.blocked !== undefined).toBe(phase === 'blocked')
  }, { timeout: 10_000, interval: 100 })
  session.checkpoint({ chat, phase })
}

/** How each CLI asks its model to compact. */
export const COMPACTION = /detailed summary|compact the conversation|context checkpoint|context summarization|anchored summary/i
/** Starting an agent. */
export const SPAWN: Record<AgentId, { name: string; namespace?: string; arguments: Record<string, unknown> }> = {
  'claude-code': { name: 'Agent', arguments: { description: 'Look around', prompt: 'SUBTASK: look', subagent_type: 'general-purpose' } },
  codex: { namespace: 'collaboration', name: 'spawn_agent', arguments: { message: 'SUBTASK: look', task_name: 'look' } },
  opencode: { name: 'task', arguments: { description: 'Look around', prompt: 'SUBTASK: look', subagent_type: 'general' } },
  pi: { name: 'subagent', arguments: { agent: 'scout', task: 'SUBTASK: look' } },
}
