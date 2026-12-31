// What the installed CLIs really did (src/test/agentTraces, recorded by
// mixedInterruptions.itest.ts and hardTimes.itest.ts), replayed over the real runtime path: the chat
// and threads must come to show the same at every point. And once more with
// no hook for any turn's end, for the CLIs that declare their status.

import { mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import { AGENTS, AGENT_HOOK_SPECS, type AgentId } from '@services/agents/contract'
import { TRACES, type AgentTrace, type AgentTraceEntry } from '../../../test/agentTrace'
import { createAgentChatHarness } from '../../../test/agentChatHarness'

vi.setConfig({ testTimeout: 40_000 })

const traces = AGENTS.flatMap(({ id }) => readdirSync(path.join(TRACES, id)).map((file) => JSON.parse(readFileSync(path.join(TRACES, id, file), 'utf8')) as AgentTrace))

/** The CLI's word that it is at rest came just after the hook that says so,
 *  and after what followed from that hook: here ahead of that. */
function restsFirst({ agentId, entries }: AgentTrace): AgentTraceEntry[] {
  const follows = (entry: AgentTraceEntry): boolean => 'did' in entry || 'messages' in entry || 'shows' in entry
    || ('hook' in entry && AGENT_HOOK_SPECS[agentId].normalize(entry.hook)?.state === 'idle')
  const ordered: AgentTraceEntry[] = []
  for (const entry of entries) {
    let at = ordered.length
    if ('declared' in entry && entry.declared !== 'working' && entry.declared !== 'blocked') {
      while (at > 0 && follows(ordered[at - 1])) at--
    }
    ordered.splice(at, 0, entry)
  }
  return ordered
}

/** A turn that seems to go on after Claude's key is interrupted once more. */
const INTERRUPTED_AGAIN = 'interrupt'

async function replay(trace: AgentTrace, keep: (entry: AgentTraceEntry) => boolean = () => true, besides?: string): Promise<void> {
  const { agentId } = trace
  const entries = restsFirst(trace)
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cate-agent-trace-'))
  const harness = await createAgentChatHarness(agentId, dir)
  const did: string[] = []
  let checked = 0
  try {
    for (const [index, entry] of entries.entries()) {
      if (!keep(entry)) continue
      const at = `entry ${index + 1} of ${entries.length}`
      // What the CLI did next followed from what Cate did.
      if (!('did' in entry)) await vi.waitFor(() => expect(harness.did.filter((one) => one !== besides).slice(0, did.length), at).toEqual(did), { timeout: 12_000 })
      if ('hook' in entry) await harness.post(entry.hook)
      else if ('declared' in entry) harness.declare(entry.declared)
      else if ('messages' in entry) harness.stored(entry.messages)
      else if ('typed' in entry) harness.type(entry.typed)
      else if ('sent' in entry) (entry.now ? harness.sendNow : harness.send)(entry.sent)
      else if ('answered' in entry) void harness.answer(entry.answered)
      else if ('did' in entry) { if (entry.did !== besides) did.push(entry.did) }
      else {
        checked++
        await vi.waitFor(() => {
          expect(harness.chat(), `${at}: ${JSON.stringify({ ...harness.chat(), items: undefined })}`).toMatchObject(entry.shows.chat)
          expect(harness.phase(), at).toBe(entry.shows.phase)
        }, { timeout: 8000 })
      }
    }
    expect(checked).toBeGreaterThan(0)
    const said = entries.findLast((entry) => 'messages' in entry) as { messages: Array<{ text: string }> }
    await vi.waitFor(() => expect(harness.chat().items.flatMap((item) => 'text' in item ? [item.text.trim()] : [])).toEqual(said.messages.map(({ text }) => text.trim())), { timeout: 5000 })
  } finally {
    await harness.dispose()
    rmSync(dir, { recursive: true, force: true })
  }
}

/** Also Claude's own word that it is idle, which comes the same way. */
const endsTurn = (agentId: AgentId, entry: AgentTraceEntry): boolean => {
  const event = 'hook' in entry ? AGENT_HOOK_SPECS[agentId].normalize(entry.hook) : null
  return event?.kind === 'turn-end' || event?.state === 'idle'
}

/** Whether the CLI declared itself at rest after every turn: not when the next
 *  prompt came at once. */
function declaresEveryRest(trace: AgentTrace): boolean {
  const { agentId, entries } = trace
  let ended = false, rested = false
  for (const entry of [...restsFirst(trace), null]) {
    const event = entry && 'hook' in entry ? AGENT_HOOK_SPECS[agentId].normalize(entry.hook) : null
    if (entry && 'declared' in entry && entry.declared !== 'working' && entry.declared !== 'blocked') rested = true
    else if (event?.kind === 'turn-end') ended = true
    if (entry && event?.kind !== 'turn-start') continue
    if (ended && !rested) return false
    ended = rested = false
  }
  return entries.some((entry) => 'declared' in entry)
}

it('has every story of every CLI', () => {
  const stories = (id: AgentId) => traces.filter(({ agentId }) => agentId === id).map(({ story }) => story).sort()
  for (const { id } of AGENTS) expect(stories(id), id).toEqual(stories('claude-code'))
  expect(traces.length).toBeGreaterThanOrEqual(44)
  for (const id of ['claude-code', 'codex', 'pi']) expect(traces.filter((trace) => trace.agentId === id && declaresEveryRest(trace)).length, id).toBeGreaterThanOrEqual(3)
})

describe.concurrent.each(traces)('$cli: $story', (trace) => {
  it('shows the same again', () => replay(trace))
  it.runIf(declaresEveryRest(trace))('although no hook says that a turn ended', () =>
    replay(trace, (entry) => !endsTurn(trace.agentId, entry), INTERRUPTED_AGAIN))
})
