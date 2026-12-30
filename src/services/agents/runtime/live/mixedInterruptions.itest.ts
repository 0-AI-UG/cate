// Longer stories in which the person goes back and forth between the chat and
// the agent's terminal, interrupts and is asked, with each installed CLI. At
// every point the chat, what threads show (`phase`), what notifies and what
// `cate agent` says must agree with what the CLI does. Opt in with
// CATE_LIVE_AGENT_CLIS=1; CATE_HOOK_SMOKE_AGENTS picks CLIs.
// CATE_RECORD_TRACES=1 records them for the replay in CI (src/test/agentTrace.ts).

import { existsSync } from 'node:fs'
import path from 'node:path'
import { describe, expect, test, vi } from 'vitest'
import type { AgentId, AgentPhase } from '../../contract'
import type { MockHookReply } from './hookMockProvider'
import { selectHookSmokeAgents } from './hookSmoke.config'
import { pause, PROMPT, withAgent, type ChatSession } from './liveChatFixture'

const LONG = 'sleep 100'
const TOOL: Record<AgentId, string> = { 'claude-code': 'Bash', codex: 'exec_command', opencode: 'bash', pi: 'bash' }
const shell = (agentId: AgentId, command: string, asks = false): MockHookReply => ({ type: 'tool', name: TOOL[agentId], arguments: {
  'claude-code': { command, description: 'Work' },
  codex: { cmd: command, yield_time_ms: 30_000, ...(asks ? { sandbox_permissions: 'require_escalated', justification: 'Run it?' } : {}) },
  opencode: { command, description: 'Work' },
  pi: { command },
}[agentId] })

/** The model does what `plan` says for the last prompt's mark, the first time;
 *  otherwise it answers it. */
const model = (agentId: AgentId, plan: Record<string, MockHookReply>) => {
  const done = new Set<string>()
  return (request: string): MockHookReply | undefined => {
    if (!request.includes('CATE_STATE') || !request.includes(`"${TOOL[agentId]}"`)) return undefined
    const last = request.match(/CATE_(?:STATE|[A-Z]\d)/g)!.at(-1)!
    if (plan[last] && !done.has(last)) { done.add(last); return { ...plan[last], ...(plan[last].type === 'tool' ? { id: `call_${last}` } : {}) } as MockHookReply }
    return { type: 'text', text: `answered ${last}` }
  }
}
const said = (session: ChatSession) => session.chat.chat().items.flatMap((item) => item.kind === 'prompt' ? [item.text.trim()] : [])
const idle = { status: 'waitingForInput', turn: null, ask: null, canReceivePrompt: true, queued: [], failed: [] }
const working = { status: 'running', canReceivePrompt: false }
const asking = (file: string) => ({ status: 'waitingForInput', canReceivePrompt: false, now: { kind: 'asking' }, ask: { request: `touch ${file}` } })
/** The chat, threads and `cate agent list` say the same. */
const everywhere = async (session: ChatSession, chat: object, phase: AgentPhase, onScreen?: string | RegExp) => {
  await session.shows(chat, onScreen)
  await vi.waitFor(async () => {
    expect(session.chat.phase()).toBe(phase)
    const listed = await session.chat.listed()
    expect(listed?.canReceivePrompt).toBe('canReceivePrompt' in chat && chat.canReceivePrompt)
    expect(listed?.blocked !== undefined).toBe(phase === 'blocked')
  }, { timeout: 10_000, interval: 100 })
  session.checkpoint({ chat, phase })
}
const agents = selectHookSmokeAgents(process.env.CATE_HOOK_SMOKE_AGENTS)

describe.skipIf(process.env.CATE_LIVE_AGENT_CLIS !== '1')('chat and terminal in turns', () => {
  describe.each(agents)('%s', (agentId) => {
    const inTurn = agentId === 'opencode' ? test : test.concurrent as typeof test
    const live = (name: string, plan: Record<string, MockHookReply>, run: (session: ChatSession) => Promise<void>, asks = false) =>
      inTurn(name, { timeout: 120_000 }, () => withAgent(agentId, model(agentId, plan), run, { asks, trace: name }))

    // Codex leaves an interrupted command running, which threads show.
    const rest = agentId === 'codex' ? 'running' : 'attention'
    live('interrupts from both sides, one turn after the other', {
      CATE_STATE: shell(agentId, LONG), CATE_A1: shell(agentId, LONG), CATE_A2: { type: 'text', text: 'partial\n\nreply', hold: true },
    }, async (session) => {
      await everywhere(session, { ...working, now: { kind: 'tool' } }, 'running', LONG)
      session.chat.send('CATE_A3 waits in the chat')
      await pause(1200)
      // In the terminal: what waits in the chat goes out next.
      await session.interrupt()
      await vi.waitFor(() => expect(said(session)).toEqual([PROMPT, 'CATE_A3 waits in the chat']), { timeout: 30_000 })
      await everywhere(session, idle, rest, 'answered CATE_A3')
      // Typed in the terminal, interrupted from the chat.
      await session.type('CATE_A1 in the terminal')
      await everywhere(session, { ...working, now: { kind: 'tool' } }, 'running')
      await pause(1200)
      session.chat.sendNow('CATE_A2 from the chat')
      await everywhere(session, working, 'running', 'partial')
      await pause(1200)
      await session.interrupt()
      await everywhere(session, { ...idle, now: { kind: 'interrupted' } }, rest)
      session.chat.send('CATE_A4 at the end')
      await everywhere(session, idle, rest, 'answered CATE_A4')
      expect(said(session)).toEqual([PROMPT, 'CATE_A3 waits in the chat', 'CATE_A1 in the terminal', 'CATE_A2 from the chat', 'CATE_A4 at the end'])
    })

    live('asks, is refused in the terminal, asks again and is allowed in the chat', {
      CATE_STATE: shell(agentId, 'touch a.txt', true), CATE_B1: shell(agentId, 'touch b.txt', true),
    }, async (session) => {
      await everywhere(session, asking('a.txt'), 'blocked', 'touch a.txt')
      // Whoever waits for it hears that a person must act; so does the person.
      expect(await session.chat.waited()).toMatchObject({ timedOut: false, agents: [{ blocked: expect.stringMatching(/^agent-asks: .*touch a\.txt/) }] })
      await vi.waitFor(() => expect(session.chat.notifications.map(({ kind }) => kind)).toEqual(['agent.needsPermission']), { timeout: 10_000 })
      session.chat.send('CATE_B1 next')
      await pause(1000)
      expect(existsSync(path.join(session.cwd, 'a.txt')), 'a held prompt answers nothing').toBe(false)
      // Once: OpenCode's second Esc would dismiss the next question.
      session.chat.type('\x1b')
      await everywhere(session, asking('b.txt'), 'blocked', 'touch b.txt')
      expect(await session.chat.answer({ kind: 'allow' })).toEqual({ ok: true })
      await everywhere(session, { ...idle, now: null }, 'attention', 'answered CATE_B1')
      expect(['a.txt', 'b.txt'].map((file) => existsSync(path.join(session.cwd, file)))).toEqual([false, true])
    }, true)

    inTurn('shows every message, as it is said', { timeout: 120_000 }, () => {
      // Twelve steps, each announced in words, more than a phone's first page.
      let step = 0
      return withAgent(agentId, (request) => {
        if (!request.includes('CATE_STATE') || !request.includes(`"${TOOL[agentId]}"`)) return undefined
        // A prompt typed while it is answered makes the CLI drop that answer and ask again.
        if (step && !request.includes(`call_${step}`)) step--
        return step++ < 12 ? { ...shell(agentId, `sleep 0.4; echo step-${step}`), id: `call_${step}`, text: `Now step ${step}.` } as MockHookReply : { type: 'text', text: `All ${request.includes('CATE_D1') ? 'and D1 ' : ''}done.` }
      }, async (session) => {
        const seenAt = new Map<string, number>()
        await vi.waitFor(() => expect(step).toBeGreaterThan(3), { timeout: 30_000 })
        await session.type('CATE_D1 while it works')
        await vi.waitFor(() => {
          const texts = session.chat.chat().items.flatMap((item) => item.kind === 'reply' ? item.text.split('\n\n') : [])
          for (const text of texts) if (!seenAt.has(text)) seenAt.set(text, Date.now())
          expect(texts.filter((text) => text.startsWith('Now step'))).toEqual(Array.from({ length: 12 }, (_, index) => `Now step ${index + 1}.`))
          expect(texts.at(-1)).toMatch(/done\.$/)
          expect(said(session)).toEqual([PROMPT, 'CATE_D1 while it works'])
        }, { timeout: 60_000, interval: 50 }).catch((error) => { throw new Error(`${error.message}\nchat: ${JSON.stringify(session.chat.chat())}\nscreen:\n${session.screen().trimEnd()}`) })
        // It grew as the agent went on, not all at the end.
        const at = [...seenAt.values()]
        expect(new Set(at).size).toBeGreaterThan(4)
        await everywhere(session, idle, 'attention')
      }, { trace: 'shows every message, as it is said' })
    })

    live('tells whoever waits for it once, when its last turn is over', {
      CATE_STATE: shell(agentId, 'sleep 4'),
    }, async (session) => {
      await everywhere(session, { ...working, now: { kind: 'tool' } }, 'running')
      session.chat.send('CATE_C1 after')
      expect(await session.chat.waited()).toMatchObject({ timedOut: false, agents: [{ state: 'waitingForInput' }] })
      expect(said(session)).toEqual([PROMPT, 'CATE_C1 after'])
      await everywhere(session, { ...idle, now: null }, 'attention', 'answered CATE_C1')
      await pause(2500)
      expect(session.chat.notifications).toHaveLength(1)
    })
  })
})
