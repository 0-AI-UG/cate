// A chat that stays open while the person works in the agent's terminal: what
// they type, queue, interrupt and clear there must show in the chat, and the
// chat must say the agent works exactly while it does. Real CLIs over the
// whole runtime path, with a fake model provider. Opt in with
// CATE_LIVE_AGENT_CLIS=1; CATE_HOOK_SMOKE_AGENTS picks CLIs.

import { existsSync } from 'node:fs'
import { writeFile } from 'node:fs/promises'
import path from 'node:path'
import { describe, expect, test, vi } from 'vitest'
import type { AgentId } from '../../contract'
import { selectHookSmokeAgents } from './hookSmoke.config'
import { pause, PROMPT, withAgent, type ChatSession } from './liveChatFixture'
import type { MockHookReply } from './hookMockProvider'

/** A command that runs until the test lets it end. */
const command = 'echo > started; n=0; while [ ! -f release ] && [ $n -lt 400 ]; do sleep 0.1; n=$((n+1)); done; echo released'
const SHELL: Record<AgentId, { name: string; arguments: Record<string, unknown> }> = {
  'claude-code': { name: 'Bash', arguments: { command, description: 'Wait' } },
  codex: { name: 'exec_command', arguments: { cmd: command, yield_time_ms: 30_000 } },
  opencode: { name: 'bash', arguments: { command, description: 'Wait' } },
  pi: { name: 'bash', arguments: { command } },
}
const WRITE: Record<AgentId, MockHookReply> = {
  'claude-code': { type: 'tool', name: 'Write', arguments: { file_path: 'new.txt', content: 'one\ntwo\n' } },
  codex: { type: 'tool', name: 'apply_patch', arguments: '*** Begin Patch\n*** Add File: new.txt\n+one\n+two\n*** End Patch' } as unknown as MockHookReply,
  opencode: { type: 'tool', name: 'write', arguments: { filePath: 'new.txt', content: 'one\ntwo\n' } },
  pi: { type: 'tool', name: 'write', arguments: { path: 'new.txt', content: 'one\ntwo\n' } },
}
/** The marks of the prompts a request carries, each once, in order. */
const marks = (request: string): string[] => [...new Set(request.match(/CATE_(?:STATE|Q\d)/g) ?? [])]

/** Answers every request about the conversation with `reply`, which gets the
 *  last prompt in it and how many it answered before. */
const model = (agentId: AgentId, reply: (last: string, index: number) => MockHookReply) => {
  let index = 0
  return (request: string): MockHookReply | undefined => {
    const last = marks(request).at(-1)
    // Titles and other side requests offer the model no shell.
    return last && request.includes(`"${SHELL[agentId].name}"`) ? reply(last, index++) : undefined
  }
}
const said = (session: ChatSession) => session.chat.chat().items.flatMap((item) => item.kind === 'prompt' ? [item.text.trim()] : [])
const replies = (session: ChatSession) => session.chat.chat().items.flatMap((item) => item.kind === 'reply' ? [item.text.trim()] : [])
const idle = { turn: null, canReceivePrompt: true, queued: [], failed: [] }
const working = { status: 'running', turn: { state: 'working' }, canReceivePrompt: false }
const eventually = (session: ChatSession, check: () => void) => vi.waitFor(check, { timeout: 40_000, interval: 100 })
  .catch((error) => { throw new Error(`${error.message}\nchat: ${JSON.stringify(session.chat.chat())}\nscreen:\n${session.screen().trimEnd()}`) })
const inCommand = (session: ChatSession) => eventually(session, () => { expect(existsSync(path.join(session.cwd, 'started')), 'the command runs').toBe(true) })
const release = (session: ChatSession) => writeFile(path.join(session.cwd, 'release'), '')
const gate = () => {
  let open = (): void => {}
  const opened = new Promise<void>((resolve) => { open = resolve })
  return { open, opened }
}

const agents = selectHookSmokeAgents(process.env.CATE_HOOK_SMOKE_AGENTS)

describe.skipIf(process.env.CATE_LIVE_AGENT_CLIS !== '1')('a chat beside the terminal', () => {
  describe.each(agents)('%s', (agentId) => {
    const inTurn = agentId === 'opencode' ? test : test.concurrent as typeof test
    const live = (name: string, reply: (last: string, index: number) => MockHookReply, run: (session: ChatSession) => Promise<void>) =>
      inTurn(name, { timeout: 120_000 }, () => withAgent(agentId, model(agentId, reply), run, {
        cliArgs: agentId === 'claude-code' ? ['--allowedTools', 'Bash,Write'] : [],
      }))
    const commandFirst = (last: string, index: number): MockHookReply => index === 0 ? { type: 'tool', ...SHELL[agentId] } : { type: 'text', text: `answered ${last}` }
    const answers = (last: string): MockHookReply => ({ type: 'text', text: `answered ${last}` })

    live('shows the lines of a file the agent wrote', (last, index) => index === 0 ? WRITE[agentId] : answers(last), async (session) => {
      await session.shows({ ...idle, now: null }, 'answered CATE_STATE')
      expect(existsSync(path.join(session.cwd, 'new.txt')), 'the file was written').toBe(true)
      expect(session.chat.chat().items.flatMap((item) => item.kind === 'steps' ? item.steps : [])).toMatchObject([
        { state: 'done', subject: 'new.txt', edits: [{ path: 'new.txt', additions: 2, deletions: 0, diff: expect.stringContaining('+one\n+two') }] },
      ])
    })

    if (agentId === 'claude-code') {
      live('says what runs while Claude summarizes a full context ahead of time', (last, index) =>
        index === 0 ? { type: 'text', text: `${'word '.repeat(9000)}answered ${last}`, promptTokens: 190_000 } : index === 1 ? { type: 'tool', ...SHELL[agentId] } : answers(last), async (session) => {
        await session.shows({ ...idle, now: null }, 'answered CATE_STATE')
        await pause(1000)
        await session.type('CATE_Q1 please')
        await inCommand(session)
        await session.shows({ ...working, now: { kind: 'tool' } })
        await release(session)
        await session.shows({ ...idle, now: null }, 'answered CATE_Q1')
      })
    }

    live('shows a prompt typed in the terminal between turns', answers, async (session) => {
      await session.shows({ ...idle, now: null }, 'answered CATE_STATE')
      await pause(1000)
      await session.type('CATE_Q1 please')
      await eventually(session, () => {
        expect(said(session)).toEqual([PROMPT, 'CATE_Q1 please'])
        expect(replies(session)).toEqual(['answered CATE_STATE', 'answered CATE_Q1'])
        expect(session.chat.chat()).toMatchObject(idle)
      })
    })

    live('shows the prompts typed in the terminal while a command runs, once each and in order', commandFirst, async (session) => {
      await inCommand(session)
      await session.type('CATE_Q1 please')
      await pause(500)
      await session.type('CATE_Q2 too')
      await pause(500)
      expect(session.chat.chat()).toMatchObject(working)
      await release(session)
      await eventually(session, () => {
        expect(said(session)).toEqual([PROMPT, 'CATE_Q1 please', 'CATE_Q2 too'])
        expect(replies(session).at(-1)).toBe('answered CATE_Q2')
        expect(session.chat.chat()).toMatchObject(idle)
      })
    })

    const first = gate(), second = gate()
    live('goes on saying that it works while it answers a prompt typed as it wrote', (last) => ({ type: 'text', text: `answered ${last}\n\nmore`, hold: last === 'CATE_STATE' ? first.opened : second.opened }), async (session) => {
      await session.shows(working)
      await pause(1500)
      await session.type('CATE_Q1 please')
      await pause(700)
      first.open()
      await eventually(session, () => { expect(session.screen()).toContain('answered CATE_Q1') })
      await session.shows(working)
      await eventually(session, () => { expect(said(session)).toContain('CATE_Q1 please') })
      await pause(2000)
      expect(session.chat.chat(), 'still').toMatchObject(working)
      second.open()
      await eventually(session, () => {
        expect(said(session)).toEqual([PROMPT, 'CATE_Q1 please'])
        expect(replies(session).at(-1)).toContain('answered CATE_Q1')
        expect(session.chat.chat()).toMatchObject(idle)
      })
    })

    live('says that a command was interrupted in the terminal, and follows the prompt typed after', commandFirst, async (session) => {
      await inCommand(session)
      await session.shows(working)
      // Codex kills one that only just started.
      await pause(1000)
      await session.interrupt()
      await session.shows({ ...idle, now: { kind: 'interrupted', text: expect.stringMatching(/^Interrupted/) } })
      await session.type('CATE_Q1 please')
      await eventually(session, () => {
        expect(said(session)).toEqual([PROMPT, 'CATE_Q1 please'])
        expect(replies(session)).toEqual(['answered CATE_Q1'])
        // Codex leaves the command running, and says so nowhere.
        expect(session.chat.chat()).toMatchObject({ ...idle, now: agentId === 'codex' ? { kind: 'background' } : null })
      })
      await release(session)
      await session.shows({ ...idle, now: null })
      const steps = session.chat.chat().items.flatMap((item) => item.kind === 'steps' ? item.steps : [])
      expect(steps.filter(({ state }) => state === 'running')).toEqual([])
    })

    const held = gate()
    live('follows an interrupt with a prompt waiting in the terminal', (last, index) => index === 0 ? { type: 'tool', ...SHELL[agentId] } : { type: 'text', text: `answered ${last}\n\nmore`, hold: held.opened }, async (session) => {
      await inCommand(session)
      await session.type('CATE_Q1 please')
      await pause(700)
      await session.interrupt()
      if (agentId === 'claude-code') {
        // It sends the waiting prompt at once.
        await eventually(session, () => { expect(session.screen()).toContain('answered CATE_Q1') })
        await session.shows(working)
        await pause(1500)
        expect(session.chat.chat(), 'still').toMatchObject(working)
      } else {
        await session.shows(idle)
        if (agentId === 'opencode') await session.type('CATE_Q2 too')
        else {
          // Once it is back in the input.
          await pause(1000)
          session.chat.type('\r')
        }
      }
      held.open()
      await eventually(session, () => {
        expect(said(session)).toEqual([PROMPT, 'CATE_Q1 please', ...(agentId === 'opencode' ? ['CATE_Q2 too'] : [])])
        expect(replies(session).at(-1)).toMatch(/^answered CATE_Q/)
        expect(session.chat.chat()).toMatchObject(idle)
      })
    })

    live('sends a prompt from the chat after one typed in the terminal, and shows both', commandFirst, async (session) => {
      await inCommand(session)
      session.chat.send('CATE_Q2 from the chat')
      await session.type('CATE_Q1 please')
      await pause(700)
      await release(session)
      await eventually(session, () => {
        expect([...said(session)].sort()).toEqual([PROMPT, 'CATE_Q1 please', 'CATE_Q2 from the chat'].sort())
        expect(replies(session).at(-1)).toBe('answered CATE_Q2')
        expect(session.chat.chat()).toMatchObject(idle)
      })
    })

    live('empties when the conversation is cleared in the terminal, and follows the new one', answers, async (session) => {
      await session.shows({ ...idle, now: null }, 'answered CATE_STATE')
      await pause(1500)
      await session.type(agentId === 'claude-code' || agentId === 'codex' ? '/clear' : '/new')
      await pause(2500)
      await session.type('CATE_Q1 please')
      await eventually(session, () => {
        expect(said(session)).toEqual(['CATE_Q1 please'])
        expect(replies(session)).toEqual(['answered CATE_Q1'])
        expect(session.chat.chat()).toMatchObject(idle)
      })
    })
  })
})
