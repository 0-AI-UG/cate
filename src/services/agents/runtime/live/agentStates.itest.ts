// What an agent chat says against what the real CLI's terminal shows, over the
// whole runtime path (src/test/agentChatHarness.ts), with a fake model
// provider. Opt in with CATE_LIVE_AGENT_CLIS=1; CATE_HOOK_SMOKE_AGENTS picks
// CLIs.

import { mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from 'node:fs/promises'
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
        if (agentId === 'claude-code') args.unshift('--permission-mode', 'default', '--allowedTools', 'Bash(sleep:*)')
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
    test('names the tool the terminal runs, then shows the reply', { timeout: 180_000 }, () => withAgent(agentId,
      (request) => request.includes('CATE_STATE') && !request.includes('call_cate_lifecycle') && request.includes(SHELL[agentId].name)
        ? { type: 'tool', ...SHELL[agentId] } : undefined,
      async ({ shows, answer }) => {
        await shows({ status: 'running', activity: { kind: 'tool', tool: 'Bash', subject: 'sleep 8' } }, 'sleep 8')
        await shows({ turn: null, activity: null, canReceivePrompt: true }, answer)
        await shows({ items: expect.arrayContaining([expect.objectContaining({ kind: 'reply', text: answer })]) })
      }))

    test.skipIf(!ASK[agentId])('waits for the person while the terminal asks', { timeout: 180_000 }, () => withAgent(agentId,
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

    test('says why the turn failed, as the terminal does', { timeout: 180_000 }, () => withAgent(agentId,
      (request) => request.includes('CATE_STATE') ? { type: 'error', message: 'PROBE provider says no' } : undefined,
      async ({ shows }) => {
        await shows({ turn: null, activity: { kind: 'failed', message: expect.stringContaining('PROBE provider says no') } }, 'PROBE provider says no')
      }))

    test('is over when the person interrupts it', { timeout: 180_000 }, () => withAgent(agentId,
      (request) => request.includes('CATE_STATE') ? { type: 'text', hold: true, text: 'partial' } : undefined,
      async ({ shows, interrupt }) => {
        await shows({ status: 'running', turn: { state: 'working' } })
        await pause(1500)
        await interrupt()
        await shows({ turn: null, activity: { kind: 'interrupted' } }, /interrupted|aborted/i)
      }))

    test('says that it compacts its context while the terminal does', { timeout: 180_000 }, () => {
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
          await shows({ status: 'running', canReceivePrompt: false, activity: { kind: 'compacting' } })
          release = true
          // Cancelled: the terminal is back at its prompt, and so is the chat.
          await interrupt()
          await shows({ turn: null, canReceivePrompt: true, activity: { kind: 'interrupted' } })
        })
    })
  })
})
