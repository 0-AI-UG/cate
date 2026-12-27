// What an agent chat says against what the real CLI's terminal shows, over the
// whole runtime path (src/test/agentChatHarness.ts), with a fake model
// provider. Opt in with CATE_LIVE_AGENT_CLIS=1; CATE_HOOK_SMOKE_AGENTS picks
// CLIs.

import { appendFile, mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from 'node:fs/promises'
import path from 'node:path'
import { tmpdir } from 'node:os'
import { describe, expect, test, vi } from 'vitest'
import { AGENT_DEFS, AGENT_INTERRUPT_INPUT, type AgentId } from '../../contract'
import { createAgentChatHarness, type AgentChatHarness } from '../../../../test/agentChatHarness'
import { runLiveCli, runLiveTui } from '../changes/liveHarness'
import { cleanHookEnv, configureHookCli, relocatedStore } from './hookCliFixture'
import { createHookMockProvider, type MockHookReply } from './hookMockProvider'
import { selectHookSmokeAgents } from './hookSmoke.config'

const PROMPT = 'CATE_STATE: go.'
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
}
const ASK: Partial<Record<AgentId, string>> = { 'claude-code': 'AskUserQuestion', codex: 'request_user_input', opencode: 'question' }

interface Session {
  chat: AgentChatHarness
  /** Waits until the chat matches and the screen shows `onScreen`. */
  shows(expected: object, onScreen?: string | RegExp): Promise<void>
  type(text: string): Promise<void>
  interrupt(): Promise<void>
  answer: string
}

const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))

async function withAgent(agentId: AgentId, reply: (request: string) => MockHookReply | undefined, run: (session: Session) => Promise<void>): Promise<void> {
  const directory = await realpath(await mkdtemp(path.join(process.platform === 'darwin' ? '/tmp' : tmpdir(), `cate-states-${agentId}-`)))
  const cwd = path.join(directory, 'repo')
  const homeDir = path.join(directory, 'store-home')
  const provider = await createHookMockProvider({ reply: (input) => reply(JSON.stringify(input)) ?? { type: 'text' } })
  let write: (data: string) => void = () => {}
  let args: string[] = []
  let screen = '', done = false
  let chat: AgentChatHarness | undefined
  let running: Promise<void> | undefined
  try {
    await mkdir(cwd)
    await runLiveCli('git', ['init', '-q'], { cwd, env: cleanHookEnv() })
    chat = await createAgentChatHarness(agentId, directory, {
      cwd, homeDir,
      write: (data) => write(data),
      configure: async () => {
        const env = cleanHookEnv()
        args = (await configureHookCli(agentId, directory, cwd, env, provider, PROMPT)).args
        if (agentId === 'claude-code') args.unshift('--permission-mode', 'default', '--allowedTools', 'Bash(sleep:*),Bash(echo:*),Agent')
        if (agentId === 'codex') await appendFile(path.join(env.CODEX_HOME, 'config.toml'), '\n[features]\nmulti_agent_v2 = true\n')
        if (agentId === 'pi') {
          // Keep almost nothing, so a short session has something to compact.
          const file = path.join(env.PI_CODING_AGENT_DIR, 'settings.json')
          await writeFile(file, JSON.stringify({ ...JSON.parse(await readFile(file, 'utf8')), compaction: { keepRecentTokens: 1 } }))
        }
        // The production store readers look under a home; the CLI's own env
        // put its store elsewhere.
        const [at, store] = relocatedStore(agentId, env)!
        await mkdir(store, { recursive: true })
        await mkdir(path.dirname(path.join(homeDir, at)), { recursive: true })
        await symlink(store, path.join(homeDir, at))
        return env
      },
    })
    const harness = chat
    running = runLiveTui(AGENT_DEFS[agentId].command, args, {
      cwd, env: harness.env, renderScreen: true, timeout: 120_000,
      onSpawn: (terminal) => { write = terminal.write; harness.present(terminal.pid) },
      onData: (data) => harness.output(data),
      complete: (current) => { screen = current; return done },
    })
    // Said by the awaits below; handled here so an early exit is not unhandled.
    running.catch(() => {})
    await run({
      chat: harness,
      answer: provider.answer,
      shows: (expected, onScreen) => vi.waitFor(() => {
        expect(harness.chat()).toMatchObject(expected)
        if (onScreen) expect(screen).toMatch(onScreen)
      }, { timeout: 45_000, interval: 100 }).catch((error) => { throw new Error(`${error.message}\nchat: ${JSON.stringify(harness.chat())}\nscreen:\n${screen.trimEnd()}`) }),
      async type(text) {
        harness.type(text)
        await pause(700)
        harness.type('\r')
      },
      async interrupt() {
        for (const key of AGENT_DEFS[agentId].interruptKeys) {
          harness.type(AGENT_INTERRUPT_INPUT[key])
          await pause(500)
        }
      },
    })
    done = true
    await running
  } finally {
    done = true
    await running?.catch(() => {})
    await chat?.dispose()
    await provider.close()
    await rm(directory, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
  }
}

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
        await rows({ finished: true })
        await vi.waitFor(() => expect(own()).toMatchObject({ status: 'finished', now: null }), { timeout: 10_000 })
        expect(own().items.flatMap((item) => item.kind === 'steps' ? item.steps : [])).toMatchObject([{ subject: 'sleep 8', state: 'done' }])
        await shows({ turn: null, now: null, canReceivePrompt: true })
      }))

    inTurn('says why the turn failed, as the terminal does', { timeout: 180_000 }, () => withAgent(agentId,
      (request) => request.includes('CATE_STATE') ? { type: 'error', message: 'PROBE provider says no' } : undefined,
      async ({ shows }) => {
        await shows({ turn: null, now: { kind: 'failed', text: expect.stringContaining('PROBE provider says no') } }, 'PROBE provider says no')
      }))

    inTurn('is over when the person interrupts it', { timeout: 180_000 }, () => withAgent(agentId,
      (request) => request.includes('CATE_STATE') ? { type: 'text', hold: true, text: 'partial' } : undefined,
      async ({ shows, interrupt }) => {
        await shows({ status: 'running', turn: { state: 'working' } })
        await pause(1500)
        await interrupt()
        await shows({ turn: null, now: { kind: 'interrupted' } }, /interrupted|aborted/i)
      }))

    inTurn('says that it compacts its context while the terminal does', { timeout: 180_000 }, () => {
      let release = false
      return withAgent(agentId,
        // Held back until the chat said it, by failing the first tries.
        (request) => COMPACTION.test(request) && !release ? { type: 'text', hold: true } : undefined,
        async ({ shows, type, interrupt, answer }) => {
          await shows({ turn: null, canReceivePrompt: true }, answer)
          // Codex refuses the command until its own turn is wrapped up.
          if (agentId === 'codex') await shows({}, 'Worked for')
          await pause(1500)
          await type('/compact')
          await shows({ status: 'running', canReceivePrompt: false, now: { kind: 'compacting' } })
          release = true
          // Cancelled: the terminal is back at its prompt, and so is the chat.
          await interrupt()
          await shows({ turn: null, canReceivePrompt: true, now: { kind: 'interrupted' } })
        })
    })
  })
})
