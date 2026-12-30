// A prompt sent now (`cate agent send --now`, the app's chat) to each
// installed CLI at work, over the whole runtime path: it interrupts the turn
// and goes next, whatever the agent was doing.
import { existsSync } from 'node:fs'
import path from 'node:path'
import { describe, expect, test, vi } from 'vitest'
import type { AgentId } from '../../contract'
import type { MockHookReply } from './hookMockProvider'
import { selectHookSmokeAgents } from './hookSmoke.config'
import { pause, withAgent, type ChatSession } from './liveChatFixture'

/** A command that would outlast the test. */
const LONG = 'sleep 100'
const shell = (agentId: AgentId, command: string, asks = false): MockHookReply => ({ type: 'tool', ...{
  'claude-code': { name: 'Bash', arguments: { command, description: 'Work' } },
  codex: { name: 'exec_command', arguments: { cmd: command, yield_time_ms: 30_000, ...(asks ? { sandbox_permissions: 'require_escalated', justification: 'Run the fixture command?' } : {}) } },
  opencode: { name: 'bash', arguments: { command, description: 'Work' } },
  pi: { name: 'bash', arguments: { command } },
}[agentId] })
const TOOL: Record<AgentId, string> = { 'claude-code': 'Bash', codex: 'exec_command', opencode: 'bash', pi: 'bash' }

/** The model does `first` for the first prompt, writes on when that was refused
 *  or stopped, and answers every later prompt. */
const firstThen = (agentId: AgentId, first: MockHookReply) => {
  const seen: string[] = []
  return {
    /** The conversation's requests, by the last prompt in each. */
    seen,
    reply(request: string): MockHookReply | undefined {
      if (!request.includes('CATE_STATE') || !request.includes(`"${TOOL[agentId]}"`)) return undefined
      const last = request.match(/CATE_(?:STATE|NOW\d?|LATER|TYPED)/g)!.at(-1)!
      seen.push(last)
      if (last !== 'CATE_STATE') return { type: 'text', text: `did ${last}` }
      return request.includes('call_cate_lifecycle') ? { type: 'text', text: 'then I', hold: true } : first
    },
  }
}
const sent = (session: ChatSession) => session.chat.chat().items.flatMap((item) => item.kind === 'prompt' && item.sent ? [item.text] : [])
const done = { queued: [], failed: [], turn: null, canReceivePrompt: true }

const agents = selectHookSmokeAgents(process.env.CATE_HOOK_SMOKE_AGENTS)

describe.skipIf(process.env.CATE_LIVE_AGENT_CLIS !== '1')('a prompt sent now', () => {
  describe.each(agents)('%s', (agentId) => {
    // Several OpenCodes that start at once wait for each other.
    const live = agentId === 'opencode' ? test : test.concurrent as typeof test

    live('stops a running command and goes before what is queued', { timeout: 120_000 }, () => {
      const model = firstThen(agentId, shell(agentId, LONG))
      return withAgent(agentId, model.reply, async (session) => {
        await session.shows({ status: 'running', now: { kind: 'tool' } }, LONG)
        session.chat.send('CATE_LATER please')
        session.chat.sendNow('CATE_NOW instead')
        await vi.waitFor(() => expect(model.seen).toEqual(['CATE_STATE', 'CATE_NOW', 'CATE_LATER']), { timeout: 40_000 })
        await session.shows(done, 'did CATE_LATER')
        expect(sent(session)).toEqual(['CATE_STATE: go.', 'CATE_NOW instead', 'CATE_LATER please'])
      })
    })

    live('stops a reply that is being written', { timeout: 120_000 }, () => {
      const model = firstThen(agentId, { type: 'text', text: 'partial\n\nreply', hold: true })
      return withAgent(agentId, model.reply, async (session) => {
        await session.shows({ status: 'running' }, 'partial')
        session.chat.sendNow('CATE_NOW instead')
        await vi.waitFor(() => expect(model.seen).toEqual(['CATE_STATE', 'CATE_NOW']), { timeout: 40_000 })
        await session.shows(done, 'did CATE_NOW')
        expect(sent(session)).toEqual(['CATE_STATE: go.', 'CATE_NOW instead'])
      })
    })

    live('dismisses a permission dialog without allowing the command', { timeout: 120_000 }, () => {
      const model = firstThen(agentId, shell(agentId, 'touch allowed.txt', true))
      return withAgent(agentId, model.reply, async (session) => {
        await session.shows({ status: 'waitingForInput', canReceivePrompt: false }, /do you want to|would you like to run|permission required|allow command/i)
        session.chat.sendNow('CATE_NOW instead')
        await vi.waitFor(() => expect(model.seen).toContain('CATE_NOW'), { timeout: 40_000 })
        await session.shows(done, 'did CATE_NOW')
        expect(existsSync(path.join(session.cwd, 'allowed.txt'))).toBe(false)
      }, { asks: true })
    })

    live('several in a row all reach the agent, in order', { timeout: 120_000 }, () => {
      const model = firstThen(agentId, shell(agentId, LONG))
      return withAgent(agentId, model.reply, async (session) => {
        await session.shows({ status: 'running', now: { kind: 'tool' } }, LONG)
        session.chat.sendNow('CATE_NOW1')
        session.chat.sendNow('CATE_NOW2')
        await vi.waitFor(() => expect(model.seen.at(-1)).toBe('CATE_NOW2'), { timeout: 40_000 })
        await session.shows(done, 'did CATE_NOW2')
        // One interrupted before the model said anything may be back in the
        // input (Claude): then both go together, each on its line.
        const prompts = sent(session)
        expect(prompts).toContain('CATE_NOW1')
        expect(['CATE_NOW2', 'CATE_NOW1\nCATE_NOW2']).toContain(prompts.at(-1))
      })
    })

    live('loses nothing a person typed that the CLI still held', { timeout: 120_000 }, () => {
      const model = firstThen(agentId, shell(agentId, LONG))
      return withAgent(agentId, model.reply, async (session) => {
        await session.shows({ status: 'running', now: { kind: 'tool' } }, LONG)
        await session.type('CATE_TYPED by hand ')
        await session.shows({}, 'CATE_TYPED')
        await pause(500)
        session.chat.sendNow('CATE_NOW instead')
        await vi.waitFor(() => expect(model.seen).toContain('CATE_NOW'), { timeout: 40_000 })
        await session.shows(done, 'did CATE_NOW')
        // What the CLI held goes along, or is back in its input.
        if (agentId === 'pi' || agentId === 'codex') {
          expect(sent(session).at(-1)).toBe('CATE_NOW instead')
          expect(session.screen()).toMatch(/CATE_TYPED by hand/)
        } else expect(sent(session).slice(1).join('\n')).toMatch(/CATE_TYPED by hand\s*\nCATE_NOW instead/)
      })
    })
  })
})
