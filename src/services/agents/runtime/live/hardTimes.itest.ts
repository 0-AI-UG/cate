// Stories in which much goes wrong or happens at once, with each installed
// CLI: at every point the chat, threads, notifications and `cate agent` must
// agree with the terminal, and nothing may stay stuck. Opt in with
// CATE_LIVE_AGENT_CLIS=1; CATE_HOOK_SMOKE_AGENTS picks CLIs.
// CATE_RECORD_TRACES=1 records them for the replay in CI (src/test/agentTrace.ts).

import { existsSync } from 'node:fs'
import path from 'node:path'
import { describe, expect, test, vi } from 'vitest'
import type { AgentId, AgentStep } from '../../contract'
import type { MockHookReply } from './hookMockProvider'
import { selectHookSmokeAgents } from './hookSmoke.config'
import { pause, PROMPT, withAgent, type ChatSession } from './liveChatFixture'
import { asking, COMPACTION, everywhere, idle, LONG, model, said, shell, SPAWN, TOOL, working } from './storyFixture'

const steps = (session: ChatSession): AgentStep[] => session.chat.chat().items.flatMap((item) => item.kind === 'steps' ? item.steps : [])
/** What the chat shows, in order: prompts, commands and replies. */
const order = (session: ChatSession) => session.chat.chat().items.flatMap((item) =>
  item.kind === 'steps' ? item.steps.map(({ subject }) => subject) : item.kind === 'subagents' ? [] : [item.text.trim()])
/** Codex lets no command into its input until its turn is wrapped up. */
const settled = async (agentId: AgentId, session: ChatSession) => {
  if (agentId === 'codex') await session.shows({}, 'Worked for')
  await pause(1500)
}
const CLEAR: Record<AgentId, string> = { 'claude-code': '/clear', codex: '/clear', opencode: '/new', pi: '/new' }
const agents = selectHookSmokeAgents(process.env.CATE_HOOK_SMOKE_AGENTS)

describe.skipIf(process.env.CATE_LIVE_AGENT_CLIS !== '1')('an agent in hard times', () => {
  describe.each(agents)('%s', (agentId) => {
    const inTurn = agentId === 'opencode' ? test : test.concurrent as typeof test
    const live = (name: string, reply: (request: string) => MockHookReply | undefined, run: (session: ChatSession) => Promise<void>, asks = false) =>
      inTurn(name, { timeout: 120_000 }, () => withAgent(agentId, reply, run, { asks, trace: name }))

    {
      const answers = model(agentId, { CATE_E1: shell(agentId, 'sleep nonsense'), CATE_E2: { type: 'text', text: 'partial\n\nreply', hold: true } })
      live('fails, runs a command that fails, is interrupted, and works on', (request) =>
        !request.includes('CATE_E1') && request.includes('CATE_STATE') ? { type: 'error', message: 'PROBE provider says no' } : answers(request),
      async (session) => {
        await everywhere(session, { turn: null, canReceivePrompt: true, now: { kind: 'failed' } }, 'attention')
        expect(session.chat.chat().now?.text).toContain('PROBE provider says no')
        await settled('claude-code', session)
        session.chat.send('CATE_E1 try this')
        await everywhere(session, { ...idle, now: null }, 'attention', 'answered CATE_E1')
        expect(steps(session)).toMatchObject([{ subject: 'sleep nonsense', state: 'failed' }])
        session.chat.send('CATE_E2 now write')
        await everywhere(session, working, 'running', 'partial')
        await pause(1000)
        await session.interrupt()
        await everywhere(session, { ...idle, now: { kind: 'interrupted' } }, 'attention')
        await session.type('CATE_E3 and on')
        await everywhere(session, { ...idle, now: null }, 'attention', 'answered CATE_E3')
        expect(said(session)).toEqual([PROMPT, 'CATE_E1 try this', 'CATE_E2 now write', 'CATE_E3 and on'])
      })
    }

    {
      let compactions = 0
      const answers = model(agentId, { CATE_F1: shell(agentId, 'echo after') })
      live('is interrupted while it compacts, compacts again, and works on', (request) =>
        COMPACTION.test(request) ? compactions++ === 0 ? { type: 'text', hold: true } : { type: 'text', text: 'A summary.', hold: pause(1500).then(() => {}) } : answers(request),
      async (session) => {
        await everywhere(session, { ...idle, now: null }, 'attention', 'answered CATE_STATE')
        await settled(agentId, session)
        await session.type('/compact')
        await everywhere(session, { ...working, now: { kind: 'compacting' } }, 'running')
        await pause(1000)
        await session.interrupt()
        await everywhere(session, { ...idle, now: { kind: 'interrupted' } }, 'attention')
        await pause(1500)
        await session.type('/compact')
        await everywhere(session, { ...working, now: { kind: 'compacting' } }, 'running')
        await everywhere(session, { ...idle, now: null }, 'attention')
        await pause(1500)
        session.chat.send('CATE_F1 go on')
        await everywhere(session, { ...idle, now: null }, 'attention', 'answered CATE_F1')
        expect(steps(session).at(-1)).toMatchObject({ subject: 'echo after', state: 'done' })
        expect(said(session).at(-1)).toBe('CATE_F1 go on')
      })
    }

    {
      const [first, second, third] = ['sleep 3', 'sleep nonsense', 'sleep 2'].map((command, index) => ({ ...shell(agentId, command), id: `call_${index + 1}` }) as Extract<MockHookReply, { type: 'tool' }> & { id: string })
      const also = [second, third].map(({ id, name, arguments: input }) => ({ id, name, arguments: input as Record<string, unknown> }))
      let asked = false
      const answers = model(agentId, {})
      live('runs three commands at once, of which one fails, and then what waited', (request) => {
        if (asked || !request.includes('CATE_STATE') || !request.includes(`"${TOOL[agentId]}"`)) return answers(request)
        asked = true
        return { ...first, also }
      }, async (session) => {
        await vi.waitFor(() => expect(steps(session)).toContainEqual(expect.objectContaining({ subject: 'sleep nonsense', state: 'failed' })), { timeout: 30_000 })
        await everywhere(session, { ...working, now: { kind: 'tool' } }, 'running')
        session.chat.send('CATE_G1 after them')
        await everywhere(session, { ...idle, now: null }, 'attention', 'answered CATE_G1')
        expect(new Map(steps(session).map(({ subject, state }) => [subject, state]))).toEqual(new Map([['sleep 3', 'done'], ['sleep nonsense', 'failed'], ['sleep 2', 'done']]))
        expect(order(session).filter((one) => !one?.startsWith('sleep'))).toEqual([PROMPT, 'answered CATE_STATE', 'CATE_G1 after them', 'answered CATE_G1'])
        expect(order(session).slice(1, 4).every((one) => one?.startsWith('sleep'))).toBe(true)
        await pause(2000)
        expect(session.chat.notifications).toHaveLength(1)
      })
    }

    live('is interrupted and cleared, then asks in the new conversation, is denied and allowed', model(agentId, {
      CATE_STATE: { type: 'text', text: 'partial\n\nreply', hold: true },
      CATE_H1: shell(agentId, 'touch h1.txt', true), CATE_H2: shell(agentId, 'touch h2.txt', true),
    }), async (session) => {
      await everywhere(session, working, 'running', 'partial')
      await pause(1000)
      await session.interrupt()
      await everywhere(session, { ...idle, now: { kind: 'interrupted' } }, 'attention')
      await pause(1000)
      await session.type(CLEAR[agentId])
      await vi.waitFor(() => expect(session.screen()).not.toContain('partial'), { timeout: 10_000 })
      await pause(1000)
      // OpenCode has no new conversation until its terminal gets a prompt.
      if (agentId === 'opencode') await session.type('CATE_H1 anew')
      else session.chat.send('CATE_H1 anew')
      await everywhere(session, asking('h1.txt'), 'blocked', 'touch h1.txt')
      expect(said(session)).toEqual(['CATE_H1 anew'])
      const old = session.chat.chat().ask!.id
      expect(await session.chat.answer({ kind: 'deny' })).toEqual({ ok: true })
      await everywhere(session, { ...idle, now: { kind: 'interrupted' } }, 'attention')
      session.chat.send('CATE_H2 again')
      await everywhere(session, asking('h2.txt'), 'blocked', 'touch h2.txt')
      // A late answer to the first says nothing to the second.
      expect(await session.chat.answer({ kind: 'allow' }, old)).not.toEqual({ ok: true })
      expect(await session.chat.answer({ kind: 'allow' })).toEqual({ ok: true })
      await everywhere(session, { ...idle, now: null }, 'attention', 'answered CATE_H2')
      expect(['h1.txt', 'h2.txt'].map((file) => existsSync(path.join(session.cwd, file)))).toEqual([false, true])
      expect(said(session)).toEqual(['CATE_H1 anew', 'CATE_H2 again'])
    }, true)

    {
      const answers = model(agentId, {})
      live('is interrupted while an agent it started works, and leaves none working', (request) => {
        const child = agentId === 'codex' ? !request.includes('"name":"followup_task"') : request.includes('SUBTASK') && !request.includes('CATE_STATE')
        if (child) return request.includes('call_sub') ? { type: 'text', text: 'Looked.' } : { ...shell(agentId, 'sleep 9'), id: 'call_sub' } as MockHookReply
        if (request.includes('CATE_J1')) return answers(request)
        if (!request.includes('CATE_STATE') || !request.includes(SPAWN[agentId].name)) return undefined
        // Codex starts one beside its turn, which goes on.
        return !request.includes('call_spawn') ? { type: 'tool', ...SPAWN[agentId], id: 'call_spawn' } : { ...shell(agentId, LONG), id: 'call_long' } as MockHookReply
      }, async (session) => {
        const rows = () => session.chat.chat().items.flatMap((item) => item.kind === 'subagents' ? item.subagents : [])
        await session.shows({ ...working, items: expect.arrayContaining([expect.objectContaining({ kind: 'subagents', subagents: [expect.objectContaining({ finished: false, doing: 'Bash · sleep 9' })] })]) })
        await pause(1000)
        await session.interrupt()
        await session.shows({ turn: null, canReceivePrompt: true, now: { kind: 'interrupted' } })
        session.chat.send('CATE_J1 on without it')
        await session.shows({ turn: null, canReceivePrompt: true, queued: [], failed: [] }, 'answered CATE_J1')
        await vi.waitFor(() => expect(rows()).toMatchObject([{ finished: true }]), { timeout: 25_000 })
        // Codex leaves the command of an interrupted turn running, and says so.
        const runsOn = agentId === 'codex'
        await everywhere(session, { ...idle, now: runsOn ? { kind: 'background' } : null }, runsOn ? 'running' : 'attention')
      })
    }

    live('shows all that happened while Cate was too busy to listen', model(agentId, {
      CATE_STATE: shell(agentId, 'sleep 2'), CATE_K1: shell(agentId, 'echo k1'),
    }), async (session) => {
      await everywhere(session, { ...working, now: { kind: 'tool' } }, 'running')
      session.busy(true)
      await vi.waitFor(() => expect(session.screen()).toContain('answered CATE_STATE'), { timeout: 40_000 })
      await settled(agentId, session)
      await session.type('CATE_K1 meanwhile')
      await vi.waitFor(() => expect(session.screen()).toContain('answered CATE_K1'), { timeout: 40_000 })
      session.busy(false)
      await vi.waitFor(() => expect(order(session)).toEqual([PROMPT, 'sleep 2', 'answered CATE_STATE', 'CATE_K1 meanwhile', 'echo k1', 'answered CATE_K1']), { timeout: 10_000 })
      await everywhere(session, { ...idle, now: null }, 'attention')
      expect(steps(session)).toMatchObject([{ state: 'done' }, { state: 'done' }])
      session.chat.send('CATE_K2 at the end')
      await everywhere(session, { ...idle, now: null }, 'attention', 'answered CATE_K2')
    })

    live('takes prompts from the chat and the terminal at once, each one time', model(agentId, {
      CATE_STATE: shell(agentId, LONG), CATE_L3: shell(agentId, 'sleep 2'),
    }), async (session) => {
      await everywhere(session, { ...working, now: { kind: 'tool' } }, 'running', LONG)
      session.chat.send('CATE_L1 waits')
      session.chat.send('CATE_L2 waits too')
      session.chat.sendNow('CATE_L3 now')
      await vi.waitFor(() => expect(said(session)).toContain('CATE_L3 now'), { timeout: 30_000 })
      session.chat.send('CATE_L4 last')
      await vi.waitFor(() => expect(said(session)).toEqual([PROMPT, 'CATE_L3 now', 'CATE_L1 waits', 'CATE_L2 waits too', 'CATE_L4 last']), { timeout: 60_000 })
      // Cate types into Claude: two that type at the same moment share its input.
      if (agentId === 'claude-code') await session.shows({}, 'answered CATE_L4')
      await session.type('CATE_L5 typed')
      await session.shows({ turn: null, canReceivePrompt: true, queued: [], failed: [] }, 'answered CATE_L5')
      await vi.waitFor(() => expect(said(session)).toEqual([PROMPT, 'CATE_L3 now', 'CATE_L1 waits', 'CATE_L2 waits too', 'CATE_L4 last', 'CATE_L5 typed']), { timeout: 10_000 })
    })
  })
})
