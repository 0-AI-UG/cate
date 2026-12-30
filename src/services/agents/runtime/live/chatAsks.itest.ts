// What an agent asks besides one command, answered from its chat against each
// installed CLI: its questions, a plan, and a command allowed from now on. What
// the agent gets is what the person said, and the terminal goes on with it.
import { existsSync } from 'node:fs'
import path from 'node:path'
import { describe, expect, test, vi } from 'vitest'
import type { AgentId } from '../../contract'
import type { MockHookReply } from './hookMockProvider'
import { selectHookSmokeAgents } from './hookSmoke.config'
import { pause, PROMPT, withAgent, type ChatSession } from './liveChatFixture'

const agents = selectHookSmokeAgents(process.env.CATE_HOOK_SMOKE_AGENTS)
const QUESTIONS = [
  { question: 'Which color?', header: 'Color', multiSelect: false, id: 'color', options: [{ label: 'Red', description: 'Warm' }, { label: 'Blue', description: 'Cold' }] },
  { question: 'Which rooms?', header: 'Rooms', multiSelect: true, multiple: true, id: 'rooms', options: [{ label: 'Hall', description: 'h' }, { label: 'Bath', description: 'b' }] },
]
/** How the CLI's own question tool is called. Pi has none: an extension asks. */
const ASK: Record<AgentId, string> = { 'claude-code': 'AskUserQuestion', codex: 'request_user_input', opencode: 'question', pi: 'ask_color' }
const PI_ASKS = `export default function (pi) {
  pi.registerTool({ name: "ask_color", label: "Ask", description: "Asks", parameters: { type: "object", properties: {} },
    async execute(_id, _input, _signal, _update, ctx) {
      const color = await ctx.ui.select("Which color?", ["Red", "Blue"])
      const name = await ctx.ui.input("Which name?", "a name")
      return { content: [{ type: "text", text: "color=" + color + " name=" + name }], details: {} }
    } })
}`
const over = { turn: null, ask: null, canReceivePrompt: true }
const shell = (agentId: AgentId, id: string, command: string): MockHookReply => agentId === 'codex'
  ? { type: 'tool', id, name: 'exec_command', arguments: { cmd: command, sandbox_permissions: 'require_escalated', justification: 'Touch it?', prefix_rule: ['touch'] } }
  : { type: 'tool', id, name: agentId === 'claude-code' ? 'Bash' : 'bash', arguments: { command, description: 'Touch' } }

describe.skipIf(process.env.CATE_LIVE_AGENT_CLIS !== '1')('what an agent asks, answered from its chat', () => {
  describe.each(agents)('%s', (agentId) => {
    // Several OpenCodes that start at once wait for each other.
    const live = agentId === 'opencode' ? test : test.concurrent as typeof test
    const made = (session: ChatSession, file: string) => existsSync(path.join(session.cwd, file))

    /** The agent asks its questions; `requests`: what its model was sent. */
    const asking = (requests: string[], run: (session: ChatSession) => Promise<void>) => withAgent(agentId, (request) => {
      // Codex names its tool only in what plan mode tells the model, from the second prompt on.
      const offered = agentId === 'codex' ? request.includes(ASK.codex) && request.split(PROMPT).length > 2 : request.includes(`"name":"${ASK[agentId]}"`)
      if (!request.includes('CATE_STATE') || request.includes('thread_title') || !offered) return undefined
      requests.push(request)
      return requests.length > 1 ? { type: 'text', text: 'DONE' }
        : { type: 'tool', id: 'call_ask', name: ASK[agentId], arguments: agentId === 'pi' ? {} : { questions: QUESTIONS } }
    }, async (session) => {
      if (agentId === 'codex') {
        // It asks only in plan mode.
        await session.shows({ turn: null, canReceivePrompt: true }, 'Worked for')
        await session.type('/plan')
        await pause(1000)
        await session.type(PROMPT)
      }
      await run(session)
    }, { ...(agentId === 'pi' ? { files: { '.pi/extensions/ask.ts': PI_ASKS }, tools: ['ask_color'] } : {}) })

    live('gets the options picked and the own words, for each question', { timeout: 120_000 }, () => {
      const requests: string[] = []
      return asking(requests, async ({ chat, shows }) => {
        if (agentId === 'pi') {
          await shows({ ask: { kind: 'questions', questions: [{ question: 'Which color?', options: [{ label: 'Red' }, { label: 'Blue' }] }] } }, 'Which color?')
          expect(await chat.answer({ kind: 'answers', answers: [['green']] })).toMatchObject({ ok: false })
          expect(await chat.answer({ kind: 'answers', answers: [['Blue']] })).toEqual({ ok: true })
          await shows({ ask: { kind: 'questions', questions: [{ question: 'Which name?', options: [], own: true }] } }, 'Which name?')
          expect(await chat.answer({ kind: 'answers', answers: [['Sky, "light"']] })).toEqual({ ok: true })
        } else {
          await shows({ ask: { kind: 'questions', questions: [
            { question: 'Which color?', header: 'Color', options: [{ label: 'Red', description: 'Warm' }, { label: 'Blue', description: 'Cold' }], own: true },
            { question: 'Which rooms?', ...(agentId === 'codex' ? {} : { multiple: true }) }] } }, 'Which color?')
          expect(await chat.answer({ kind: 'answers', answers: [['Blue']] })).toMatchObject({ ok: false })
          expect(await chat.answer({ kind: 'answers', answers: [['Sky "light"'], agentId === 'codex' ? ['Bath'] : ['Hall', 'Bath']] })).toEqual({ ok: true })
        }
        await shows({ ...over, now: null }, 'DONE')
        // Beside the options, which the call itself has.
        const said = (text: string) => requests[1].split(text).length - 1
        expect(said('Sky')).toBeGreaterThan(0)
        expect(said('light')).toBeGreaterThan(0)
        if (agentId === 'pi') expect(requests[1]).toContain('color=Blue')
        else expect(said('Bath')).toBeGreaterThan(1)
      })
    })

    live('asks no more in the chat once its terminal answered', { timeout: 120_000 }, () => asking([], async ({ chat, shows, type }) => {
      await shows({ ask: { kind: 'questions' } }, 'Which color?')
      const { id } = chat.chat().ask!
      chat.type('\r')
      if (agentId === 'pi') await type('Sky')
      else {
        await pause(700)
        if (agentId === 'claude-code') { chat.type(' '); await pause(300); chat.type('\x1b[C') } else if (agentId === 'opencode') { chat.type('\r'); await pause(300); chat.type('\t') }
        await pause(500)
        chat.type('\r')
      }
      await shows({ ...over, now: null }, 'DONE')
      expect(await chat.answer({ kind: 'answers', answers: [['Red'], ['Hall']] }, id)).toMatchObject({ ok: false })
    }))

    // Pi has no permissions of its own.
    live.skipIf(agentId === 'pi')('runs the like without asking once it is always allowed', { timeout: 120_000 }, () => {
      let turn = 0
      return withAgent(agentId, (request) => {
        if (!request.includes('CATE_STATE') || request.includes('thread_title') || !request.includes(agentId === 'codex' ? 'exec_command' : agentId === 'opencode' ? '"bash"' : '"Bash"')) return undefined
        const file = ['a.txt', 'b.txt'][turn++]
        return file ? shell(agentId, `call_${file[0]}`, `touch ${file}`) : { type: 'text', text: 'DONE' }
      }, async (session) => {
        await session.shows({ ask: { kind: 'permission', request: 'touch a.txt', always: expect.stringMatching(/touch|Edits/) } }, 'touch a.txt')
        expect(await session.chat.answer({ kind: 'allow', always: true })).toEqual({ ok: true })
        await session.shows({ ...over, now: null }, 'DONE')
        expect([made(session, 'a.txt'), made(session, 'b.txt')]).toEqual([true, true])
      }, { asks: true })
    })

    describe.skipIf(agentId !== 'claude-code' && agentId !== 'codex')('a plan', () => {
      /** The agent plans until its plan is approved. */
      const planning = (seen: string[], run: (session: ChatSession) => Promise<void>) => withAgent(agentId, (request) => {
        if (agentId === 'codex') {
          if (!request.includes('CATE_PLAN')) return undefined
          seen.push(request)
          return request.includes('Implement the plan.') ? { type: 'text', text: 'DONE' }
            : { type: 'text', text: `I looked.\n<proposed_plan>\n# Paint ${seen.length}\n\n- wash\n</proposed_plan>` }
        }
        const file = /[^\s"'`\\]+\/plans\/[\w-]+\.md/.exec(request)?.[0]
        if (!request.includes('CATE_STATE') || !file || !request.includes('"ToolSearch"')) return undefined
        seen.push(request)
        const last = request.lastIndexOf('call_')
        const step = last < 0 ? '' : request.slice(last, last + 9)
        // Claude loads the tool only when its model looks for it.
        if (!step) return { type: 'tool', id: 'call_s', name: 'ToolSearch', arguments: { query: 'select:ExitPlanMode' } }
        if (step.startsWith('call_w')) return { type: 'tool', id: `call_x${seen.length}`, name: 'ExitPlanMode', arguments: {} }
        if (step.startsWith('call_x') && !request.slice(request.lastIndexOf('call_w')).includes('Make it blue')) return { type: 'text', text: 'DONE' }
        return { type: 'tool', id: `call_w${seen.length}`, name: 'Write', arguments: { file_path: file, content: `# Paint ${seen.filter((one) => one.includes('Make it blue')).length + 1}\n\n- wash\n` } }
      }, async (session) => {
        if (agentId === 'codex') {
          await session.shows({ turn: null, canReceivePrompt: true }, 'Worked for')
          await session.type('/plan')
          await pause(1000)
          await session.type('CATE_PLAN')
        }
        await session.shows({ status: 'waitingForInput', now: { kind: 'asking' }, ask: { kind: 'plan', plan: expect.stringContaining('# Paint 1') } }, 'Paint 1')
        await run(session)
      }, { mode: 'plan' })

      live('is changed as the person says, then approved', { timeout: 120_000 }, () => {
        const seen: string[] = []
        return planning(seen, async ({ chat, shows, screen }) => {
          await vi.waitFor(() => expect(chat.notifications.at(-1)).toMatchObject({ kind: 'agent.needsPermission', body: expect.stringContaining('plan') }), { timeout: 5000 })
          const { id } = chat.chat().ask!
          expect(await chat.answer({ kind: 'revise', text: 'Make it blue' })).toEqual({ ok: true })
          await vi.waitFor(() => { expect(chat.chat().ask).toMatchObject({ kind: 'plan' }); expect(chat.chat().ask!.id).not.toBe(id) }, { timeout: 30_000 })
          expect(seen.join('\n')).toContain('Make it blue')
          await pause(700)
          expect(await chat.answer({ kind: 'allow' })).toEqual({ ok: true })
          await shows({ ...over, now: null }, 'DONE')
          await pause(700)
          // Nothing in the terminal waits for the same answer.
          expect(screen().slice(screen().lastIndexOf('DONE'))).not.toMatch(/Implement this plan|Would you like to proceed/)
          expect(screen().slice(screen().lastIndexOf('DONE'))).not.toMatch(/plan mode/i)
        })
      })

      live('is over once the terminal goes on with it', { timeout: 120_000 }, () => planning([], async ({ chat, shows }) => {
        const { id } = chat.chat().ask!
        await pause(700)
        chat.type('\r')
        await shows({ ...over, now: null }, 'DONE')
        expect(await chat.answer({ kind: 'allow' }, id)).toMatchObject({ ok: false })
      }))

      // Codex has no such choice.
      live.skipIf(agentId === 'codex')('is approved with its edits', { timeout: 120_000 }, () => planning([], async ({ chat, shows, screen }) => {
        expect(chat.chat().ask).toMatchObject({ always: 'Edits to files, until this session ends' })
        expect(await chat.answer({ kind: 'allow', always: true })).toEqual({ ok: true })
        await shows({ ...over, now: null }, 'DONE')
        expect(screen()).toMatch(/accept edits on/i)
      }))
    })
  })
})
