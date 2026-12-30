// A real agent CLI in the middle of a turn that the test controls: its model
// is fake, its tool call runs until released, and its replies stream until
// released. Everything the CLI does is kept in one log, in order: the hooks it
// runs and the requests it makes to its model, each with the prompts in it.

import { existsSync } from 'node:fs'
import { mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { randomUUID } from 'node:crypto'
import { AGENT_DEFS, AGENT_INTERRUPT_INPUT, type AgentConversationMessage, type AgentHookEvent, type AgentId } from '../../contract'
import { createAgentHooks } from '../hooks/agentHooks'
import { typePrompt } from '../promptInput'
import { createAgentStatusMachine } from '../status'
import { runLiveCli, runLiveTui } from '../changes/liveHarness'
import { askFirst, cleanHookEnv, configureHookCli, relocatedStore } from './hookCliFixture'
import { createHookMockProvider, type MockHookReply } from './hookMockProvider'

export const START = 'CATE_START go'

/** A command that runs until the test releases it, by its number. */
const waitCommand = (gate: number) => `sh wait.sh ${gate}`
export function waitingTool(agentId: AgentId, gate: number, asks = false): MockHookReply {
  const id = `call_wait_${gate}`
  switch (agentId) {
    case 'claude-code': return { type: 'tool', id, name: 'Bash', arguments: { command: waitCommand(gate), description: 'Wait' } }
    // Long enough that the call itself lasts until the command ends.
    case 'codex': return { type: 'tool', id, name: 'exec_command', arguments: { cmd: waitCommand(gate), yield_time_ms: 30_000,
      ...(asks ? { sandbox_permissions: 'require_escalated', justification: 'Run the fixture command?' } : {}) } }
    case 'opencode': return { type: 'tool', id, name: 'bash', arguments: { command: waitCommand(gate), description: 'Wait' } }
    case 'pi': return { type: 'tool', id, name: 'bash', arguments: { command: waitCommand(gate) } }
  }
}
const SHELL_TOOL: Record<AgentId, string> = { 'claude-code': 'Bash', codex: 'exec_command', opencode: 'bash', pi: 'bash' }

export type QueueLogEntry =
  | { at: 'hook'; kind: AgentHookEvent['kind']; name: string; automatic?: true; interrupted?: true }
  /** A request to the model for the conversation: the prompts new in it since
   *  the request before, in order. */
  | { at: 'request'; prompts: string[]; body: string }
  /** The CLI asks its model to compact the conversation. */
  | { at: 'compaction'; body: string }
  /** A request of an agent this one started (its task starts with SUBTASK). */
  | { at: 'subagent'; body: string }

export interface QueueSession {
  log: QueueLogEntry[]
  /** The log in short: `turn-start`, `turn-end`, and `model(<new prompts>)`. */
  story(): string[]
  requests(): Array<Extract<QueueLogEntry, { at: 'request' }>>
  screen(): string
  /** As the runtime types a prompt: one paste, then Enter. */
  send(text: string): Promise<void>
  key(data: string): void
  interrupt(): Promise<void>
  /** A waiting command runs. */
  started(gate: number): boolean
  /** Lets a waiting command end. */
  release(gate: number): Promise<void>
  /** What the submit hook was asked for, one per call. */
  contexts: string[]
  canReceivePrompt(): boolean
  conversation(): Promise<AgentConversationMessage[]>
  until(what: string, check: () => boolean | Promise<boolean>, timeout?: number): Promise<void>
  /** Waits until the turn is over and nothing more came for a while. */
  settled(): Promise<void>
}

const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms))

/** The prompts the tests send, as they stand in a model request. */
const PROMPTS = /CATE_(?:START|Q\d+)/g
const QUIET_MS = 2_000
/** How each CLI asks its model to compact. */
const COMPACTION = /detailed summary|compact the conversation|context checkpoint|context summarization|anchored summary/i

/** OpenCodes that start at once wait for each other: one starts at a time. */
let openCodeStart = Promise.resolve()

export async function withQueue(agentId: AgentId, options: {
  /** The reply to the `index`th request of the conversation. */
  reply: (index: number, body: string) => MockHookReply
  /** Every command asks the person first. */
  asks?: boolean
  /** The reply to a request to compact. */
  compaction?: MockHookReply
  /** The reply to the `index`th request of an agent this one started. */
  subagent?: (index: number) => MockHookReply
}, run: (session: QueueSession) => Promise<void>): Promise<void> {
  const directory = await realpath(await mkdtemp(path.join(process.platform === 'darwin' ? '/tmp' : tmpdir(), `cate-queue-${agentId}-`)))
  const cwd = path.join(directory, 'repo')
  const homeDir = path.join(directory, 'store-home')
  const terminalId = `queue-${randomUUID()}`
  const hooks = createAgentHooks({ hooksDir: path.join(directory, 'hooks'), changesDir: path.join(directory, 'changes'), homeDir })
  const status = createAgentStatusMachine(() => {})
  status.notePresence(terminalId, true, false, agentId)
  const log: QueueLogEntry[] = []
  const contexts: string[] = []
  let session: AgentHookEvent | undefined
  let changedAt = Date.now()
  const off = hooks.subscribe((event) => {
    if (event.terminalId !== terminalId) return
    status.noteHookEvent(event)
    if (event.sessionId && !event.subagent) session = { ...session, ...event }
    changedAt = Date.now()
    log.push({ at: 'hook', kind: event.kind, name: String(event.raw.hook_event_name ?? event.raw.type ?? ''),
      ...(event.automatic ? { automatic: true } : {}), ...(event.interrupted ? { interrupted: true } : {}) })
  })
  hooks.setPromptContext(terminalId, async () => {
    const context = `CATE_CONTEXT_${contexts.length}`
    contexts.push(context)
    return context
  })
  let index = 0
  let subagentIndex = 0
  let before: string[] = []
  const provider = await createHookMockProvider({ reply: (input) => {
    const body = JSON.stringify(input)
    // After compacting, the summary's words stay in every request.
    if (COMPACTION.test(body) && !/CATE_Q\d/.test(body)) {
      log.push({ at: 'compaction', body })
      return options.compaction ?? { type: 'text' }
    }
    // Its task is its first prompt; the one that started it has it only as a call.
    if (body.includes('SUBTASK') && !body.includes('CATE_START')) {
      log.push({ at: 'subagent', body })
      return options.subagent?.(subagentIndex++) ?? { type: 'text' }
    }
    // Titles and other side requests offer the model no shell.
    if (!JSON.stringify(input.tools ?? null).includes(`"${SHELL_TOOL[agentId]}"`) || !/CATE_(START|Q\d)/.test(body)) return { type: 'text' }
    const all = body.match(PROMPTS) ?? []
    const left = [...before]
    const prompts = all.filter((prompt) => {
      const known = left.indexOf(prompt)
      if (known >= 0) left.splice(known, 1)
      return known < 0
    })
    before = all
    changedAt = Date.now()
    log.push({ at: 'request', prompts, body })
    return options.reply(index++, body)
  } })
  const listeners = new Set<() => void>()
  let write: (data: string) => void = () => {}
  let screen = '', done = false
  let running: Promise<void> | undefined
  try {
    await mkdir(cwd)
    await writeFile(path.join(cwd, 'wait.sh'), 'echo > "started-$1"\nn=0\nwhile [ ! -f "release-$1" ] && [ $n -lt 600 ]; do sleep 0.1; n=$((n+1)); done\necho "released $1"\n')
    const env = cleanHookEnv()
    await runLiveCli('git', ['init', '-q'], { cwd, env })
    await hooks.prepareWorkspace(cwd, {}, undefined, agentId)
    const { args } = await configureHookCli(agentId, directory, cwd, env, provider, START)
    if (agentId === 'claude-code') args.unshift('--permission-mode', 'default', ...(options.asks ? [] : ['--allowedTools', 'Bash(sh wait.sh:*)']))
    if (options.asks) await askFirst(agentId, cwd)
    if (agentId === 'pi') {
      // Keep almost nothing, so a short session has something to compact.
      const file = path.join(env.PI_CODING_AGENT_DIR, 'settings.json')
      await writeFile(file, JSON.stringify({ ...JSON.parse(await readFile(file, 'utf8')), compaction: { keepRecentTokens: 1 } }))
    }
    const [at, store] = relocatedStore(agentId, env)!
    await mkdir(store, { recursive: true })
    await mkdir(path.dirname(path.join(homeDir, at)), { recursive: true })
    await symlink(store, path.join(homeDir, at))
    hooks.registerChangeTerminal(terminalId, { cwd, panelId: terminalId })
    const terminalEnv = await hooks.envForPty(terminalId, env, { [agentId]: 'on' }, cwd, undefined, agentId)
    let failed: unknown
    let up = (): void => {}
    if (agentId === 'opencode') {
      const turn = openCodeStart
      openCodeStart = turn.then(() => new Promise<void>((resolve) => { up = resolve }))
      await turn
    }
    running = runLiveTui(AGENT_DEFS[agentId].command, args, {
      cwd, env: terminalEnv, renderScreen: true, timeout: 150_000,
      onSpawn: (terminal) => { write = terminal.write },
      onData: () => { for (const listener of [...listeners]) listener() },
      complete: (current) => { screen = current; return done },
    })
    running.catch((error) => { failed = error; up() })
    const story = () => log.flatMap((entry) => entry.at === 'request' ? [`model(${entry.prompts.map((prompt) => prompt.slice(5)).join(' ')})`]
      : entry.at !== 'hook' ? [entry.at]
      : entry.kind === 'turn-start' || entry.kind === 'turn-end' || entry.kind === 'permission-wait'
        ? [entry.kind + (entry.automatic ? ' automatic' : '') + (entry.interrupted ? ' interrupted' : '')] : [])
    const until: QueueSession['until'] = async (what, check, timeout = 30_000) => {
      const deadline = Date.now() + timeout
      while (!await check()) {
        if (failed) throw failed
        if (Date.now() > deadline) throw new Error(`${agentId}: never ${what}\n${story().join('\n')}\nscreen:\n${screen.trimEnd()}`)
        await pause(50)
      }
    }
    if (agentId === 'opencode') await until('started', () => log.length > 0).finally(() => up())
    await run({
      log, story, contexts, until,
      requests: () => log.flatMap((entry) => entry.at === 'request' ? [entry] : []),
      screen: () => screen,
      send: (text) => typePrompt({
        write: (data) => write(data),
        onOutput: (listener) => { listeners.add(listener); return () => { listeners.delete(listener) } },
      }, text, true),
      key: (data) => write(data),
      async interrupt() {
        for (const [position, key] of AGENT_DEFS[agentId].interruptKeys.entries()) {
          if (position > 0) await pause(150)
          write(AGENT_INTERRUPT_INPUT[key])
        }
      },
      started: (gate) => existsSync(path.join(cwd, `started-${gate}`)),
      release: (gate) => writeFile(path.join(cwd, `release-${gate}`), ''),
      canReceivePrompt: () => status.canReceivePrompt(terminalId),
      async conversation() {
        if (!session?.sessionId) return []
        return await hooks.readConversation({ agentId, sessionId: session.sessionId, cwd, transcriptPath: session.transcriptPath, leafId: session.leafId }) ?? []
      },
      // At its prompt after its first turn, not while it still opens.
      settled: () => until('settled', () => log.some(({ at }) => at === 'request') && status.canReceivePrompt(terminalId) && Date.now() - changedAt > QUIET_MS, 60_000),
    })
    done = true
    await running
  } finally {
    done = true
    await running?.catch(() => {})
    off()
    hooks.dispose()
    await provider.close()
    await rm(directory, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
  }
}
