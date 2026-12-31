// A real agent CLI under the whole runtime path and the chat the app shows of
// it (src/test/agentChatHarness.ts), with a fake model provider.

import { existsSync } from 'node:fs'
import { appendFile, cp, mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from 'node:fs/promises'
import path from 'node:path'
import { tmpdir } from 'node:os'
import { expect, vi } from 'vitest'
import { AGENT_DEFS, AGENT_INTERRUPT_INPUT, type AgentId } from '../../contract'
import { createAgentTraceRecorder } from '../../../../test/agentTrace'
import { createAgentChatHarness, type AgentChatHarness } from '../../../../test/agentChatHarness'
import { runLiveCli, runLiveTui } from '../changes/liveHarness'
import { askFirst, cleanHookEnv, configureHookCli, relocatedStore } from './hookCliFixture'
import { createHookMockProvider, type MockHookReply } from './hookMockProvider'

/** What the agent is started with. */
export const PROMPT = 'CATE_STATE: go.'

export interface ChatSession {
  chat: AgentChatHarness
  /** Waits until the chat matches and the screen shows `onScreen`. */
  shows(expected: object, onScreen?: string | RegExp): Promise<void>
  type(text: string): Promise<void>
  interrupt(): Promise<void>
  answer: string
  /** What the CLI's screen shows now. */
  screen(): string
  /** The checkout the agent works in. */
  cwd: string
  /** Cate hears nothing the CLI says meanwhile; only in a story with a `trace`. */
  busy(busy: boolean): void
  /** What the chat and threads show here, for the replay in CI. */
  checkpoint(shown: { chat: object; phase: string | null }): void
}

export const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))

/** Pi's own subagent extension, as the installed CLI ships it, and an agent. */
async function addPiSubagents(home: string): Promise<void> {
  const { stdout } = await runLiveCli('which', ['pi'], { cwd: home, env: cleanHookEnv() })
  let root = path.dirname(await realpath(stdout.trim()))
  while (!existsSync(path.join(root, 'examples/extensions/subagent'))) {
    if (root === path.dirname(root)) throw new Error('Pi ships no subagent extension')
    root = path.dirname(root)
  }
  await cp(path.join(root, 'examples/extensions/subagent'), path.join(home, 'extensions/subagent'), { recursive: true })
  await mkdir(path.join(home, 'agents'), { recursive: true })
  await writeFile(path.join(home, 'agents/scout.md'), '---\nname: scout\ndescription: Looks around\n---\nLook around.\n')
}

/** `asks`: every command asks the person first. `mode`: Claude's permission mode. `files`: put into the checkout. `tools`: more tools for Pi. `cliEnv`: more environment for
 *  the CLI. `cliArgs`: more arguments for the CLI. */
export async function withAgent(agentId: AgentId, reply: (request: string) => MockHookReply | undefined, run: (session: ChatSession) => Promise<void>, { asks = false, mode = 'default', files = {}, tools = [], cliEnv = {}, cliArgs = [], trace }: { trace?: string; asks?: boolean; mode?: string; files?: Record<string, string>; tools?: string[]; cliEnv?: Record<string, string>; cliArgs?: string[] } = {}): Promise<void> {
  const directory = await realpath(await mkdtemp(path.join(process.platform === 'darwin' ? '/tmp' : tmpdir(), `cate-states-${agentId}-`)))
  const cwd = path.join(directory, 'repo')
  const homeDir = path.join(directory, 'store-home')
  const provider = await createHookMockProvider({ reply: (input) => reply(JSON.stringify(input)) ?? { type: 'text' } })
  let write: (data: string) => void = () => {}
  let args: string[] = []
  let screen = '', done = false
  let chat: AgentChatHarness | undefined
  let running: Promise<void> | undefined
  const recording = process.env.CATE_RECORD_TRACES === '1'
  const recorder = trace
    ? createAgentTraceRecorder({ agentId, story: trace, cli: recording ? (await runLiveCli(AGENT_DEFS[agentId].command, ['--version'], { cwd: directory, env: cleanHookEnv() })).stdout.trim() : '' }, directory) : undefined
  try {
    await mkdir(cwd)
    await runLiveCli('git', ['init', '-q'], { cwd, env: cleanHookEnv() })
    chat = await createAgentChatHarness(agentId, directory, {
      cwd, homeDir, trace: recorder,
      write: (data) => write(data),
      configure: async () => {
        const env = { ...cleanHookEnv(), ...cliEnv }
        args = (await configureHookCli(agentId, directory, cwd, env, provider, PROMPT)).args
        if (agentId === 'claude-code') args.unshift('--permission-mode', mode, ...(asks ? [] : ['--allowedTools', 'Bash(sleep:*),Bash(echo:*),Agent']))
        args.unshift(...cliArgs)
        if (asks) await askFirst(agentId, cwd)
        for (const [name, text] of Object.entries(files)) {
          await mkdir(path.dirname(path.join(cwd, name)), { recursive: true })
          await writeFile(path.join(cwd, name), text)
        }
        if (agentId === 'codex') await appendFile(path.join(env.CODEX_HOME, 'config.toml'), '\n[features]\nmulti_agent_v2 = true\n')
        if (agentId === 'pi') {
          await addPiSubagents(env.PI_CODING_AGENT_DIR)
          args[args.indexOf('--tools') + 1] += `,${['subagent', ...tools].join()}`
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
      screen: () => screen,
      cwd,
      busy: (busy) => { recorder!.busy(busy) },
      checkpoint: (shown) => { recorder?.add({ shows: shown }) },
      shows: (expected, onScreen) => vi.waitFor(() => {
        expect(harness.chat()).toMatchObject(expected)
        if (onScreen) expect(screen).toMatch(onScreen)
      }, { timeout: 45_000, interval: 100 }).catch((error) => { throw new Error(`${error.message}\nchat: ${JSON.stringify(harness.chat())}\nscreen:\n${screen.trimEnd()}`) }),
      async type(text) {
        harness.type(text)
        // An Enter that arrives with the text is part of it.
        const plain = (value: string) => value.replace(/\s/g, '')
        await vi.waitFor(() => expect(plain(screen)).toContain(plain(text)), { timeout: 20_000 })
        await pause(700)
        harness.type('\r')
      },
      async interrupt() {
        const keys = AGENT_DEFS[agentId].interruptKeys
        // OpenCode ignores its first key for a while after an earlier
        // interrupt: a person who sees it work on presses again.
        for (let tries = 0; tries === 0 || (keys.length > 1 && tries < 3 && harness.phase() === 'running'); tries++) {
          for (const key of keys) {
            harness.type(AGENT_INTERRUPT_INPUT[key])
            await pause(500)
          }
          await pause(500)
        }
      },
    })
    done = true
    await running
    if (recording) await recorder?.save()
  } finally {
    done = true
    await running?.catch(() => {})
    await chat?.dispose()
    recorder?.close()
    await provider.close()
    await rm(directory, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
  }
}
