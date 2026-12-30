// What an agent chat says against what the real CLI's terminal shows, over the
// whole runtime path (src/test/agentChatHarness.ts), with a fake model
// provider. Opt in with CATE_LIVE_AGENT_CLIS=1; CATE_HOOK_SMOKE_AGENTS picks
// CLIs.

import { describe, expect, test, vi } from 'vitest'
import type { AgentId } from '../../contract'
import { selectHookSmokeAgents } from './hookSmoke.config'
import { pause, PROMPT, withAgent } from './liveChatFixture'

/** How each CLI asks its model to compact. */
const COMPACTION = /detailed summary|compact the conversation|context checkpoint|context summarization|anchored summary/i
const QUESTION = { question: 'Which color?', header: 'Color', multiSelect: false, id: 'color', options: [{ label: 'Red', description: 'r' }, { label: 'Blue', description: 'b' }] }
const SHELL: Record<AgentId, { name: string; arguments: Record<string, unknown> }> = {
  'claude-code': { name: 'Bash', arguments: { command: 'sleep 8', description: 'Wait' } },
  codex: { name: 'exec_command', arguments: { cmd: 'sleep 8' } },
  opencode: { name: 'bash', arguments: { command: 'sleep 8', description: 'Wait' } },
  pi: { name: 'bash', arguments: { command: 'sleep 8' } },
}
/** A command the turn does not wait for, where a CLI has those. */
const BACKGROUND: Partial<Record<AgentId, { name: string; arguments: Record<string, unknown> }>> = {
  'claude-code': { name: 'Bash', arguments: { command: 'sleep 9; echo CATE_BG_DONE', description: 'Wait in background', run_in_background: true } },
  codex: { name: 'exec_command', arguments: { cmd: 'sleep 9; echo CATE_BG_DONE', yield_time_ms: 1000 } },
}
/** Starting an agent, where a CLI does so by itself. */
const SPAWN: Partial<Record<AgentId, { name: string; namespace?: string; arguments: Record<string, unknown> }>> = {
  'claude-code': { name: 'Agent', arguments: { description: 'Look around', prompt: 'SUBTASK: look', subagent_type: 'general-purpose' } },
  codex: { namespace: 'collaboration', name: 'spawn_agent', arguments: { message: 'SUBTASK: look', task_name: 'look' } },
  opencode: { name: 'task', arguments: { description: 'Look around', prompt: 'SUBTASK: look', subagent_type: 'general' } },
  pi: { name: 'subagent', arguments: { agent: 'scout', task: 'SUBTASK: look' } },
}
const ASK: Partial<Record<AgentId, string>> = { 'claude-code': 'AskUserQuestion', codex: 'request_user_input', opencode: 'question' }

const agents = selectHookSmokeAgents(process.env.CATE_HOOK_SMOKE_AGENTS)

describe.skipIf(process.env.CATE_LIVE_AGENT_CLIS !== '1')('an agent chat against its terminal', () => {
  describe.each(agents)('%s', (agentId) => {
    // Several OpenCodes that start at once wait for each other.
    const inTurn = agentId === 'opencode' ? test : test.concurrent as typeof test
    inTurn('names the tool the terminal runs, then shows the reply', { timeout: 180_000 }, () => withAgent(agentId,
      (request) => request.includes('CATE_STATE') && !request.includes('call_cate_lifecycle') && request.includes(SHELL[agentId].name)
        ? { type: 'tool', ...SHELL[agentId] } : undefined,
      async ({ shows, answer }) => {
        await shows({ status: 'running', now: { kind: 'tool', text: expect.stringContaining('Bash') } }, 'sleep 8')
        await shows({ turn: null, now: null, canReceivePrompt: true }, answer)
        await shows({ items: expect.arrayContaining([expect.objectContaining({ kind: 'reply', text: answer })]) })
      }))

    inTurn.skipIf(!ASK[agentId])('waits for the person while the terminal asks', { timeout: 180_000 }, () => withAgent(agentId,
      (request) => request.includes('CATE_STATE') && !request.includes('call_cate_lifecycle') && (agentId === 'codex' ? /plan mode/i.test(request) && request.split(PROMPT).length > 2 : request.includes(ASK[agentId]!))
        ? { type: 'tool', name: ASK[agentId]!, arguments: { questions: [QUESTION] } } : undefined,
      async ({ shows, type, answer }) => {
        if (agentId === 'codex') {
          // It asks only in plan mode.
          await shows({ turn: null, canReceivePrompt: true }, answer)
          await shows({}, 'Worked for')
          await type('/plan')
          await pause(1000)
          await type(PROMPT)
        }
        await shows({ status: 'waitingForInput', turn: null, canReceivePrompt: false }, 'Which color?')
      }))

    inTurn('sends what waited while a command ran, in order', { timeout: 180_000 }, () => withAgent(agentId,
      (request) => request.includes('CATE_STATE') && !request.includes('call_cate_lifecycle') && request.includes(SHELL[agentId].name)
        ? { type: 'tool', ...SHELL[agentId] } : undefined,
      async ({ chat, shows, answer }) => {
        await shows({ status: 'running', now: { kind: 'tool' } }, 'sleep 8')
        chat.send('CATE_STATE first')
        chat.send('CATE_STATE second')
        await shows({ queued: [{ text: 'CATE_STATE first' }, { text: 'CATE_STATE second' }] })
        await shows({ queued: [], failed: [], turn: null, now: null, canReceivePrompt: true }, answer)
        const said = chat.chat().items.flatMap((item) => item.kind === 'prompt' ? [{ text: item.text.trim(), sent: item.sent }] : [])
        expect(said.slice(-2)).toEqual([{ text: 'CATE_STATE first', sent: true }, { text: 'CATE_STATE second', sent: true }])
        const [step] = chat.chat().items.flatMap((item) => item.kind === 'steps' ? item.steps : [])
        expect(step).toMatchObject({ tool: 'Bash', subject: 'sleep 8', state: 'done', endedAt: expect.any(String) })
      }))

    inTurn.skipIf(!BACKGROUND[agentId])('says that a command runs on after the turn, sends a prompt meanwhile, and says its end', { timeout: 180_000 }, () => withAgent(agentId,
      (request) => request.includes('CATE_STATE') && !request.includes('call_cate_lifecycle') && request.includes(BACKGROUND[agentId]!.name)
        ? { type: 'tool', ...BACKGROUND[agentId]! } : undefined,
      async ({ chat, shows }) => {
        const step = () => chat.chat().items.flatMap((item) => item.kind === 'steps' ? item.steps : [])[0]
        await shows({ turn: null, canReceivePrompt: true, now: { kind: 'background', since: expect.any(String) } })
        expect(step()).toMatchObject({ state: 'running', background: true })
        expect(chat.phase()).toBe('running')
        chat.send('CATE_STATE meanwhile')
        await shows({ queued: [], failed: [], turn: null, now: null, canReceivePrompt: true })
        expect(step()).toMatchObject({ state: 'done', background: true })
      }))

    inTurn.skipIf(!SPAWN[agentId])('shows an agent it started at work, in its row and its own chat, until it ended', { timeout: 180_000 }, () => withAgent(agentId,
      (request) => {
        // Codex starts one with the chat so far, and without the tools to start more.
        if (agentId === 'codex' ? !request.includes('"name":"followup_task"') : request.includes('SUBTASK') && !request.includes('CATE_STATE')) return request.includes('call_sub') ? { type: 'text', text: 'Looked.' } : { type: 'tool', ...SHELL[agentId], id: 'call_sub' }
        return request.includes('CATE_STATE') && !request.includes('call_cate_lifecycle') && request.includes(SPAWN[agentId]!.name) ? { type: 'tool', ...SPAWN[agentId]! } : undefined
      },
      async ({ chat, shows }) => {
        const rows = (expected: object) => shows({ items: expect.arrayContaining([expect.objectContaining({ kind: 'subagents', subagents: [expect.objectContaining(expected)] })]) })
        await rows({ finished: false, doing: 'Bash · sleep 8' })
        const row = chat.chat().items.find(({ kind }) => kind === 'subagents') as { subagents: Array<{ id: string }> }
        const own = chat.openSubagent(row.subagents[0].id)
        await vi.waitFor(() => expect(own()).toMatchObject({ status: 'running', now: { kind: 'tool', since: expect.any(String) } }), { timeout: 5000 })
        expect(chat.phase()).toBe('running')
        expect(chat.notifications).toEqual([])
        await rows({ finished: true })
        await vi.waitFor(() => expect(own()).toMatchObject({ status: 'finished', now: null }), { timeout: 10_000 })
        expect(own().items.flatMap((item) => item.kind === 'steps' ? item.steps : [])).toMatchObject([{ subject: 'sleep 8', state: 'done' }])
        await shows({ turn: null, now: null, canReceivePrompt: true })
        await vi.waitFor(() => expect(chat.notifications).toMatchObject([{ kind: 'agent.needsInput' }]), { timeout: 10_000 })
        expect(chat.phase()).toBe('attention')
      }))

    // Off unless the person turns it on in OpenCode.
    inTurn.skipIf(agentId !== 'opencode')('does not need attention while an agent it left in the background works', { timeout: 180_000 }, () => withAgent(agentId,
      (request) => {
        if (request.includes('SUBTASK') && !request.includes('CATE_STATE')) return request.includes('call_sub') ? { type: 'text', text: 'Looked.' } : { type: 'tool', ...SHELL[agentId], id: 'call_sub' }
        return request.includes('CATE_STATE') && !request.includes('call_cate_lifecycle') && request.includes('"task"')
          ? { type: 'tool', name: 'task', arguments: { ...SPAWN.opencode!.arguments, background: true } } : undefined
      },
      async ({ chat, shows }) => {
        await shows({ turn: null, canReceivePrompt: true, now: { kind: 'background', text: expect.stringContaining('Agent working') } })
        await pause(3000)
        expect(chat.phase()).toBe('running')
        expect(chat.notifications).toEqual([])
        await shows({ turn: null, now: null, canReceivePrompt: true })
        await vi.waitFor(() => expect(chat.notifications).toMatchObject([{ kind: 'agent.needsInput' }]), { timeout: 10_000 })
        expect(chat.phase()).toBe('attention')
      }, { cliEnv: { OPENCODE_EXPERIMENTAL_BACKGROUND_SUBAGENTS: 'true' } }))

    inTurn('says why the turn failed, as the terminal does', { timeout: 180_000 }, () => withAgent(agentId,
      (request) => request.includes('CATE_STATE') ? { type: 'error', message: 'PROBE provider says no' } : undefined,
      async ({ chat, shows }) => {
        await shows({ turn: null, now: { kind: 'failed', text: expect.stringContaining('PROBE provider says no') } }, 'PROBE provider says no')
        // Words, not the provider's JSON.
        expect(chat.chat().now?.text).not.toMatch(/^\s*\{/)
      }))

    inTurn('is over when the person interrupts it', { timeout: 180_000 }, () => withAgent(agentId,
      (request) => request.includes('CATE_STATE') ? { type: 'text', hold: true, text: 'partial' } : undefined,
      async ({ shows, interrupt }) => {
        await shows({ status: 'running', turn: { state: 'working' } })
        await pause(1500)
        await interrupt()
        await shows({ turn: null, now: { kind: 'interrupted' } }, /interrupted|aborted/i)
      }))

    inTurn('says that it compacts its context while the terminal does', { timeout: 180_000 }, () => withAgent(agentId,
      // Never answered: the chat may say it before the CLI asks its model.
      (request) => COMPACTION.test(request) ? { type: 'text', hold: true } : undefined,
      async ({ shows, type, interrupt, answer }) => {
        await shows({ turn: null, canReceivePrompt: true }, answer)
        // Codex refuses the command until its own turn is wrapped up.
        if (agentId === 'codex') await shows({}, 'Worked for')
        await pause(1500)
        await type('/compact')
        await shows({ status: 'running', canReceivePrompt: false, now: { kind: 'compacting' } })
        // Cancelled: the terminal is back at its prompt, and so is the chat.
        await interrupt()
        await shows({ turn: null, canReceivePrompt: true, now: { kind: 'interrupted' } })
      }))

    inTurn('tells nobody that a compaction the person asked for is over', { timeout: 180_000 }, () => withAgent(agentId,
      (request) => COMPACTION.test(request) ? { type: 'text', text: 'A summary.', hold: pause(1500).then(() => {}) } : undefined,
      async ({ chat, shows, type, answer }) => {
        await shows({ turn: null, canReceivePrompt: true }, answer)
        if (agentId === 'codex') await shows({}, 'Worked for')
        await pause(1500)
        const before = chat.notifications.length
        await type('/compact')
        await shows({ status: 'running', now: { kind: 'compacting' } })
        await shows({ turn: null, now: null, canReceivePrompt: true })
        await pause(1000)
        expect(chat.notifications).toHaveLength(before)
      }))
  })
})
