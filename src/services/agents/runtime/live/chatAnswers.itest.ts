// Answering an agent from its chat, against each installed CLI over the whole
// runtime path: the chat shows what is asked, an answer goes the way a client's
// does, and what the chat shows and the agent gets is the same for every CLI.
import { existsSync } from 'node:fs'
import path from 'node:path'
import { describe, expect, test, vi } from 'vitest'
import type { AgentAsk, AgentId } from '../../contract'
import type { MockHookReply } from './hookMockProvider'
import { selectHookSmokeAgents } from './hookSmoke.config'
import { pause, withAgent, type ChatSession } from './liveChatFixture'

type Call = { name: string; arguments: Record<string, unknown> }

const touch = (file: string): Record<AgentId, Call> => ({
  'claude-code': { name: 'Bash', arguments: { command: `touch ${file}`, description: 'Touch' } },
  codex: { name: 'exec_command', arguments: { cmd: `touch ${file}`, sandbox_permissions: 'require_escalated', justification: 'Touch the file?' } },
  opencode: { name: 'bash', arguments: { command: `touch ${file}`, description: 'Touch' } },
  pi: { name: 'bash', arguments: { command: `touch ${file}` } },
})

/** The model makes each of `replies`' calls (at once), then says DONE. Only the
 *  agent's own requests count, not the ones for a title. */
const makes = (agentId: AgentId, replies: Call[][], then?: MockHookReply) => {
  const requests: string[] = []
  return {
    requests,
    reply(request: string): MockHookReply | undefined {
      if (!request.includes('CATE_STATE') || !request.includes(`"${touch('')[agentId].name}"`)) return undefined
      const turn = requests.push(request)
      const [first, ...also] = (replies[turn - 1] ?? []).map((call, index) => ({ id: `call_${turn}_${index}`, ...call }))
      return first ? { type: 'tool', ...first, also } : then ?? { type: 'text', text: 'DONE' }
    },
  }
}
const commandOf = (ask: AgentAsk | null) => ask?.kind === 'permission' ? ask.request : undefined
const over = { turn: null, ask: null, canReceivePrompt: true }
const asking = (ask: object | null) => ({ status: 'waitingForInput', turn: null, canReceivePrompt: false, now: { kind: 'asking' }, ask })
const permission = (file: string) => asking({ request: `touch ${file}` })

const agents = selectHookSmokeAgents(process.env.CATE_HOOK_SMOKE_AGENTS)

describe.skipIf(process.env.CATE_LIVE_AGENT_CLIS !== '1')('answering an agent from its chat', () => {
  describe.each(agents)('%s', (agentId) => {
    // Several OpenCodes that start at once wait for each other.
    const live = agentId === 'opencode' ? test : test.concurrent as typeof test
    const made = (session: ChatSession, ...files: string[]) => files.map((file) => existsSync(path.join(session.cwd, file)))

    live('allows the command it asks for', { timeout: 120_000 }, () => {
      const model = makes(agentId, [[touch('a.txt')[agentId]]])
      return withAgent(agentId, model.reply, async (session) => {
        await session.shows(permission('a.txt'), 'touch a.txt')
        expect(await session.chat.answer({ kind: 'allow' })).toEqual({ ok: true })
        await session.shows({ ...over, now: null }, 'DONE')
        expect(made(session, 'a.txt')).toEqual([true])
      }, { asks: true })
    })

    live('denies it, which stops the turn', { timeout: 120_000 }, () => {
      // A CLI that would go on is still at it when it is stopped.
      const model = makes(agentId, [[touch('a.txt')[agentId]]], { type: 'text', text: 'going on', hold: true })
      return withAgent(agentId, model.reply, async (session) => {
        await session.shows(permission('a.txt'), 'touch a.txt')
        expect(await session.chat.answer({ kind: 'deny' })).toEqual({ ok: true })
        await session.shows({ ...over, now: { kind: 'interrupted' } })
        await pause(1500)
        expect(session.chat.chat()).toMatchObject({ ...over, now: { kind: 'interrupted' } })
        expect(made(session, 'a.txt')).toEqual([false])
      }, { asks: true })
    })

    live('asks until the last of several commands is answered, in the chat or the terminal, each once', { timeout: 120_000 }, () => {
      const files = ['a.txt', 'b.txt', 'c.txt']
      const model = makes(agentId, [files.map((file) => touch(file)[agentId])])
      return withAgent(agentId, model.reply, async (session) => {
        const { chat, shows, screen } = session
        // Codex shows them in an order of its own; each answer goes to its request.
        const dialog = () => agentId === 'codex' ? commandOf(chat.chat().ask) : screen().match(/touch \w\.txt/g)?.at(-1)
        const asked: string[] = []
        await shows({ now: { kind: 'asking' } })
        while (asked.length < files.length) {
          await vi.waitFor(() => {
            expect(chat.chat()).toMatchObject({ now: { kind: 'asking' } })
            expect(asked).not.toContain(dialog())
          }, { timeout: 30_000 })
          await pause(1000)
          const shown = dialog()!
          const { ask } = chat.chat()
          // What the chat offers is what the terminal shows, or it offers nothing.
          if (ask) {
            expect(commandOf(ask)).toBe(shown)
            expect(await chat.answer({ kind: 'allow' })).toEqual({ ok: true })
          } else chat.type('\r')
          asked.push(shown)
          expect(files.filter((file) => made(session, file)[0] && !asked.includes(`touch ${file}`))).toEqual([])
        }
        await shows({ ...over, now: null }, 'DONE')
        expect(made(session, ...files)).toEqual([true, true, true])
      }, { asks: true })
    })

    live('answers that very ask, whatever the person picked in the terminal, and refuses an old answer', { timeout: 120_000 }, () => {
      const model = makes(agentId, [[touch('a.txt')[agentId]]])
      return withAgent(agentId, model.reply, async (session) => {
        const { chat, shows } = session
        await shows(permission('a.txt'), 'touch a.txt')
        const { id } = chat.chat().ask!
        chat.type('\x1b[I') // The terminal's own word that it has focus.
        expect(chat.chat().ask?.id).toBe(id)
        chat.type('\x1b[B')
        await pause(500)
        expect(chat.chat().ask?.id).toBe(id)
        expect(await chat.answer({ kind: 'allow' }, id)).toEqual({ ok: true })
        await shows({ ...over, now: null }, 'DONE')
        expect(await chat.answer({ kind: 'allow' }, id)).toMatchObject({ ok: false })
        expect(made(session, 'a.txt')).toEqual([true])
      }, { asks: true })
    })
  })
})
