import fs, { mkdirSync, mkdtempSync, rmSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AGENT_BOOT_MS } from './status'
import { panelDefinition } from '@panels/definitions'
import { createTerminalService, type ActivityScan, type EnvContributor, type LaunchResolver, type PtyProcess, type PtySpawner, type SpawnInfo } from '@services/terminal/runtime'
import { createLogger } from '@kernel/log/contract'
import { RpcError } from '@kernel/rpc/contract'
import type { PanelRecord, Relation } from '@workspace/document/contract'
import { TERMINAL_RESTORE_LAUNCH } from '@services/terminal/contract'
import { AGENTS, AGENT_DEFS, AGENT_HOOK_SPECS, AGENT_LAUNCH, ATTACHMENTS_ONLY_PROMPT, agentLaunchCommand, agentPhase, type AgentConversation, type AgentId, type AgentStep } from '../contract'
import { createAgentsCore, type AgentsCore } from './core'
import type { AgentsDocument } from './promptContext'
import type { RelationContextMode } from '@workspace/relations/contract'
import { AGENT_SESSION_STORES } from './sessions'
import { createTerminalAgents, type AgentTerminalService, type TerminalAgents } from './terminal'
import { AGENT_WAIT_SETTLE_MS } from './settle'
import type { NotificationEvent } from '@workspace/notifications/contract'


function fakeTerminal() {
  const contributors = new Set<EnvContributor>()
  const intents = new Map<string, LaunchResolver>()
  const inputs = new Set<(id: string, data: string) => void>()
  const exits = new Set<(id: string, code: number) => void>()
  const activity = new Set<(scan: ActivityScan) => void>()
  const outputs = new Set<(id: string, data: string) => void>()
  const writes: Array<{ id: string; data: string }> = []
  /** The program draws what is typed, as an agent TUI does. */
  const program = { echo: true }
  /** Each terminal's working directory now: where it started, until `cd`. */
  const cwds = new Map<string, string>()
  const add = <T>(set: Set<T>, value: T) => { set.add(value); return () => { set.delete(value) } }
  const service: AgentTerminalService = {
    registerEnvContributor: (c) => add(contributors, c),
    registerLaunchIntent: (kind, resolver) => { intents.set(kind, resolver); return () => { intents.delete(kind) } },
    onInput: (o) => add(inputs, o),
    onOutput: (o) => add(outputs, o),
    onExit: (o) => add(exits, o),
    onActivity: (o) => add(activity, o),
    write: (id, data) => {
      writes.push({ id, data })
      for (const o of inputs) o(id, data)
      if (program.echo) queueMicrotask(() => { for (const o of outputs) o(id, data) })
    },
    cwd: async (id) => cwds.get(id) ?? null,
    read: async () => ({ alt: false, text: '' }),
    statuses: () => ({}),
  }
  return {
    service,
    writes,
    program,
    output(id: string, data: string): void {
      for (const o of outputs) o(id, data)
    },
    intents,
    /** The shell in `terminalId` changed directory. */
    cd(terminalId: string, dir: string): void {
      cwds.set(terminalId, dir)
    },
    async spawn(info: Partial<SpawnInfo> & { terminalId: string; panelId: string; cwd: string }): Promise<Record<string, string>> {
      cwds.set(info.terminalId, info.cwd)
      let env: Record<string, string> = { PATH: '/usr/bin' }
      for (const contribute of contributors) {
        const extra = await contribute({ launch: null, executable: '/bin/zsh', args: [], env, ...info })
        if (extra) env = { ...env, ...extra }
      }
      return env
    },
    scan(terminalId: string, panelId: string, processName?: string): void {
      for (const o of activity) {
        o({
          terminalId,
          panelId,
          pid: 1,
          activity: processName ? { type: 'running', processName } : { type: 'idle' },
          readsInput: true,
          tree: procTree,
        })
      }
    },
    exit(terminalId: string, code: number): void {
      for (const o of exits) o(terminalId, code)
    },
  }
}

function fakeDocument(panels: PanelRecord[], relations: Relation[] = []) {
  const modes = new Map<string, RelationContextMode>()
  const titles: Array<{ panelId: string; title: string }> = []
  const document: AgentsDocument = {
    panel: (id) => panels.find((panel) => panel.id === id),
    panels: () => panels,
    relations: () => relations,
    note: () => null, skill: () => null,
    worktreePath: () => undefined,
    setRelationContextMode: (id, mode) => {
      modes.set(id, mode)
      const record = panels.find((panel) => panel.id === id)
      if (record) record.fields = { ...record.fields, relationContextMode: mode }
    },
    setTitleFromAgent: (panelId, title) => { titles.push({ panelId, title }) },
    onChange: () => () => {},
  }
  /** Patches a panel record, as a document op would. */
  const set = (id: string, patch: Partial<PanelRecord>) => {
    const index = panels.findIndex((panel) => panel.id === id)
    panels[index] = { ...panels[index], ...patch }
  }
  return { document, modes, titles, set }
}

/** The process table both the scan and a hook post's pid lookup see. */
let procTree = { nameByPid: new Map<number, string>(), childrenByPid: new Map<number, number[]>() }
const dirs: string[] = []
const tmp = (name: string) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), `cate-terminal-agents-${name}-`))
  dirs.push(dir)
  return dir
}

let terminal: ReturnType<typeof fakeTerminal>
let doc: ReturnType<typeof fakeDocument>
let agents: AgentsCore
let agentTerminals: TerminalAgents
let notifications: NotificationEvent[]
/** Patches the stand-in Git returns, one per snapshot. */
let snapshots: string[]
let root: string
let stampsFile: string
let hookConfig: Partial<Record<AgentId, 'on' | 'off'>>
let flushConnected: (panelId: string) => Promise<void>

async function post(env: Record<string, string>, agentId: string, payload: Record<string, unknown>, pid?: number): Promise<string> {
  const response = await fetch(`${env.CATE_HOOK_ENDPOINT}/hook`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', authorization: `Bearer ${env.CATE_HOOK_TOKEN}` },
    body: JSON.stringify({ agentId, terminalId: env.CATE_TERMINAL_ID, pid, payload }),
  })
  return response.text()
}

beforeEach(() => {
  snapshots = []
  notifications = []
  procTree = { nameByPid: new Map(), childrenByPid: new Map() }
  hookConfig = {}
  flushConnected = async () => {}
  root = tmp('root')
  stampsFile = path.join(tmp('agents-stamps'), 'stamps.json')
  terminal = fakeTerminal()
  doc = fakeDocument([
    { id: 'term', type: 'terminal', title: 'Terminal', fields: {} },
    { id: 'browser', type: 'browser', title: 'Browser', fields: {} },
  ], [{ id: 'r', from: { kind: 'panel', id: 'browser' }, to: { kind: 'panel', id: 'term' } }])
  agents = createAgentsCore({
    root,
    agentsDir: tmp('agents'),
    trust: { isTrusted: () => true, requireTrusted: () => {} },
    settings: { agentHookInjection: () => hookConfig },
    relationRole: (type) => panelDefinition(type)?.relation,
    panelContent: async () => null,
    readableFile: async (file) => typeof file === 'string' ? file : file.name,
    flushConnected: (panelId) => flushConnected(panelId),
    skills: { automatic: () => [], mark: () => '', reference: async () => ({ description: '', path: null }) },
    hostsAgent: (type) => panelDefinition(type)?.hostsAgent === true,
    document: doc.document,
    resolveCheckout: async (cwd) => cwd ?? root,
    patchHistory: { snapshot: async () => snapshots.shift() ?? '', capture: async () => undefined, reconcile: async () => new Map() },
    snapshot: async () => procTree,
    notify: (event) => { notifications.push(event) },
    homeDir: tmp('home'),
    hookOptions: {
      titleRetryDelaysMs: [0],
      sessionStores: { ...AGENT_SESSION_STORES, 'claude-code': { ...AGENT_SESSION_STORES['claude-code'], title: async () => 'Fix login bug', conversation: async () => [{ role: 'user', text: 'hi' }] } },
    },
  }, (base) => agentTerminals = createTerminalAgents(base, terminal.service, { stampsFile, env: () => ({}) }))
})

afterEach(() => {
  agentTerminals.dispose()
  agents.dispose()
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true })
})

describe('terminal agents', () => {
  it('reports untrusted hooks and clears the warning when real lifecycle events arrive', async () => {
    vi.spyOn(agents.hooks, 'hooksInstalled').mockResolvedValue(true)
    vi.spyOn(agents.hooks, 'hookTrust').mockResolvedValue('approval-required')
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    procTree.nameByPid.set(1, 'codex')
    terminal.scan('pty-1', 'term', 'codex')
    await vi.waitFor(() => expect(agents.panels.state('term')?.hooksNeedApproval).toBe(true))
    expect(agents.panels.state('term')?.canReceivePrompt).toBe(false)
    await post(env, 'codex', { hook_event_name: 'UserPromptSubmit', session_id: 'approved', cwd: root })
    expect(agents.panels.state('term')?.hooksNeedApproval).toBeUndefined()
    expect(agents.panels.state('term')?.status).toBe('running')
  })

  it('ends an agent\'s running tool call for its recorded edits when the agent quits', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    const gone = vi.spyOn(agents.hooks, 'changeAgentGone')
    procTree.nameByPid.set(1, 'codex')
    terminal.scan('pty-1', 'term', 'codex')
    await post(env, 'codex', { hook_event_name: 'PreToolUse', session_id: 's', tool_use_id: 'c', tool_name: 'Bash', tool_input: { command: 'sleep 9' }, cwd: root })
    terminal.scan('pty-1', 'term', 'codex')
    expect(gone).not.toHaveBeenCalled()
    procTree.nameByPid.delete(1)
    await vi.waitFor(() => { terminal.scan('pty-1', 'term'); expect(gone).toHaveBeenCalledWith('pty-1') })
  })

  it('says when Codex does not tell whether it runs the hooks, and holds the prompt without calling it at work', async () => {
    vi.spyOn(agents.hooks, 'hooksInstalled').mockResolvedValue(true)
    const trust = vi.spyOn(agents.hooks, 'hookTrust').mockResolvedValue('unknown')
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    agents.send('term', 'Fix it')
    procTree.nameByPid.set(1, 'codex')
    terminal.scan('pty-1', 'term', 'codex')
    await vi.waitFor(() => expect(trust).toHaveBeenCalledTimes(1))
    // One read may just have been slow.
    expect(agents.panels.state('term')?.hooksUnconfirmed).toBeUndefined()
    expect(agents.panels.state('term')?.status).toBe('running')
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 4_000)
    try {
      await vi.waitFor(() => {
        terminal.scan('pty-1', 'term', 'codex')
        expect(agents.panels.state('term')).toMatchObject({ hooksUnconfirmed: true, status: 'notRunning', canReceivePrompt: false })
      })
    } finally { clock.mockRestore() }
    expect(terminal.writes).toEqual([])
    await post(env, 'codex', { hook_event_name: 'UserPromptSubmit', session_id: 'typed', cwd: root })
    expect(agents.panels.state('term')).toMatchObject({ status: 'running' })
    expect(agents.panels.state('term')?.hooksUnconfirmed).toBeUndefined()
  })

  it.each(AGENTS.filter((agent) => AGENT_HOOK_SPECS[agent.id].reportsAtLaunch))('says when $displayName opened but reports nothing, as at its folder trust dialog', async ({ id, command }) => {
    vi.spyOn(agents.hooks, 'hooksInstalled').mockResolvedValue(true)
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    agents.send('term', 'Fix it')
    terminal.scan('pty-1', 'term', command)
    // It may only be slow to open.
    await vi.waitFor(() => expect(agents.hooks.hooksInstalled).toHaveBeenCalledTimes(1))
    expect(agents.panels.state('term')).toMatchObject({ status: 'running' })
    expect(agents.panels.state('term')?.hooksUnconfirmed).toBeUndefined()
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 4_000)
    try {
      await vi.waitFor(() => {
        terminal.scan('pty-1', 'term', command)
        expect(agents.panels.state('term')).toMatchObject({ hooksUnconfirmed: true, status: 'notRunning', canReceivePrompt: false })
      })
    } finally { clock.mockRestore() }
    expect(terminal.writes).toEqual([])
    await post(env, id, id === 'pi' ? { type: 'session_start', sessionId: 'sess-1', cwd: root } : { hook_event_name: 'SessionStart', session_id: 'sess-1', cwd: root })
    expect(agents.panels.state('term')?.hooksUnconfirmed).toBeUndefined()
  })

  it('a just opened agent takes prompts once booted with trusted hooks, before its first hook', async () => {
    vi.spyOn(agents.hooks, 'hooksInstalled').mockResolvedValue(true)
    const trust = vi.spyOn(agents.hooks, 'hookTrust').mockResolvedValue('trusted')
    await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    procTree.nameByPid.set(1, 'codex')
    terminal.scan('pty-1', 'term', 'codex')
    expect(agentPhase(agents.panels.state('term') ?? undefined)).toBe('attention')
    expect(agents.panels.state('term')?.canReceivePrompt).toBe(false)

    const start = Date.now()
    const clock = vi.spyOn(Date, 'now').mockReturnValue(start + AGENT_BOOT_MS)
    try {
      await vi.waitFor(() => {
        terminal.scan('pty-1', 'term', 'codex')
        expect(agents.panels.state('term')).toMatchObject({ status: 'waitingForInput', canReceivePrompt: true })
      })

      // Hooks that cannot report never allow typing.
      trust.mockResolvedValue('approval-required')
      clock.mockReturnValue(start + 20_000)
      await vi.waitFor(() => {
        terminal.scan('pty-1', 'term', 'codex')
        expect(agentPhase(agents.panels.state('term') ?? undefined)).toBe('unknown')
        expect(agents.panels.state('term')?.canReceivePrompt).toBe(false)
      })
    } finally { clock.mockRestore() }
  })

  it('an agent that reports as it opens is never typed into before it does', async () => {
    // Claude Code may show its folder trust dialog first: an Enter would answer it.
    const installed = vi.spyOn(agents.hooks, 'hooksInstalled').mockResolvedValue(true)
    await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    procTree.nameByPid.set(1, 'claude')
    terminal.scan('pty-1', 'term', 'claude')
    await vi.waitFor(() => expect(installed).toHaveBeenCalled())
    await new Promise((resolve) => setTimeout(resolve, 10))
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + AGENT_BOOT_MS)
    try {
      terminal.scan('pty-1', 'term', 'claude')
      expect(agents.panels.state('term')).toMatchObject({ present: true, canReceivePrompt: false })
    } finally { clock.mockRestore() }
  })

  it('an agent starting with a prompt on its way works from the start', async () => {
    const launch = { kind: AGENT_LAUNCH.start, params: { agentId: 'opencode' } }
    await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root, launch })
    const { id } = agents.send('term', 'Fix it')
    procTree.nameByPid.set(1, 'opencode')
    terminal.scan('pty-1', 'term', 'opencode')
    expect(agents.panels.state('term')).toMatchObject({ status: 'running', canReceivePrompt: false })
    expect(agentPhase(agents.panels.state('term') ?? undefined)).toBe('running')
    agents.withdraw('term', id)
    expect(agents.panels.state('term')?.status).toBe('notRunning')
  })

  it('a permission notification waits the settle time, and an answer at the terminal withdraws it', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', 'claude')
    await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
    const ask = { hook_event_name: 'Notification', notification_type: 'permission_prompt', message: 'Run rm -rf build', session_id: 'sess-1', cwd: root }
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
      await post(env, 'claude-code', ask)
      expect(agents.panels.state('term')?.status).toBe('waitingForInput')
      terminal.service.write('pty-1', '\r')
      await vi.advanceTimersByTimeAsync(AGENT_WAIT_SETTLE_MS * 2)
      expect(notifications).toEqual([])

      await post(env, 'claude-code', ask)
      await vi.advanceTimersByTimeAsync(AGENT_WAIT_SETTLE_MS)
    } finally {
      vi.useRealTimers()
    }
    expect(notifications).toEqual([{ kind: 'agent.needsPermission', panelId: 'term', title: 'Claude Code needs permission', body: 'Run rm -rf build' }])
  })

  it('an agent that exits within the settle time sends no notification', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', 'claude')
    await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
      await post(env, 'claude-code', { hook_event_name: 'Stop', session_id: 'sess-1', cwd: root })
      terminal.exit('pty-1', 0)
      await vi.advanceTimersByTimeAsync(AGENT_WAIT_SETTLE_MS * 2)
    } finally {
      vi.useRealTimers()
    }
    expect(notifications).toEqual([])
  })

  it('rechecks silent agents after hook trust changes without inventing lifecycle state', async () => {
    vi.spyOn(agents.hooks, 'hooksInstalled').mockResolvedValue(true)
    const trust = vi.spyOn(agents.hooks, 'hookTrust').mockResolvedValue('approval-required')
    await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    procTree.nameByPid.set(1, 'codex')
    terminal.scan('pty-1', 'term', 'codex')
    await vi.waitFor(() => expect(agents.panels.state('term')?.hooksNeedApproval).toBe(true))
    trust.mockResolvedValue('trusted')
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 16_000)
    try {
      terminal.scan('pty-1', 'term', 'codex')
      await vi.waitFor(() => expect(agents.panels.state('term')?.hooksNeedApproval).toBeUndefined())
      expect(agents.panels.state('term')?.canReceivePrompt).toBe(false)
      expect(agents.panels.state('term')?.status).toBe('notRunning')
    } finally { clock.mockRestore() }
  })

  it('checks the hooks of a silent agent again only after 15 seconds', async () => {
    const start = Date.now()
    let now = start
    const clock = vi.spyOn(Date, 'now').mockImplementation(() => now)
    const checkedAt: number[] = []
    vi.spyOn(agents.hooks, 'hooksInstalled').mockImplementation(async () => { checkedAt.push(now - start); return true })
    vi.spyOn(agents.hooks, 'hookTrust').mockResolvedValue('approval-required')
    try {
      await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
      procTree.nameByPid.set(1, 'codex')
      terminal.scan('pty-1', 'term', 'codex')
      await vi.waitFor(() => expect(agents.panels.state('term')?.hooksNeedApproval).toBe(true))
      // Each check starts by looking where the agent runs.
      const started = vi.spyOn(terminal.service, 'cwd')
      now = start + 14_000
      terminal.scan('pty-1', 'term', 'codex')
      expect(started).not.toHaveBeenCalled()
      now = start + 16_000
      terminal.scan('pty-1', 'term', 'codex')
      await vi.waitFor(() => expect(checkedAt).toEqual([0, 16_000]))
    } finally { clock.mockRestore() }
  })

  it('reads an exactly identified process session before Codex sends its first hook', async () => {
    const identify = vi.spyOn(agents.hooks, 'identifyProcessSession').mockResolvedValue({ agentId: 'codex', sessionId: 'resumed', cwd: root })
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    procTree.nameByPid.set(1, 'zsh')
    procTree.nameByPid.set(42, 'codex')
    procTree.childrenByPid.set(1, [42])
    terminal.scan('pty-1', 'term', 'codex')
    await vi.waitFor(() => expect(agents.panels.state('term')?.session).toMatchObject({ sessionId: 'resumed' }))
    expect(identify).toHaveBeenCalledWith('codex', 42)
    // Discovery supplies identity, never a fabricated turn or input readiness.
    expect(agents.panels.state('term')?.canReceivePrompt).toBe(false)
    await post(env, 'codex', { hook_event_name: 'SessionStart', session_id: 'hook-session', cwd: root })
    expect(agents.panels.state('term')?.session?.sessionId).toBe('hook-session')
    identify.mockRestore()
  })

  it('does not apply an in-flight process lookup after its PTY exits', async () => {
    let resolve!: (value: { agentId: 'codex'; sessionId: string; cwd: string }) => void
    const identify = vi.spyOn(agents.hooks, 'identifyProcessSession').mockImplementation(() => new Promise((done) => { resolve = done }))
    await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    procTree.nameByPid.set(1, 'codex')
    terminal.scan('pty-1', 'term', 'codex')
    terminal.exit('pty-1', 0)
    resolve({ agentId: 'codex', sessionId: 'gone', cwd: root })
    await Promise.resolve()
    expect(agents.panels.state('term')?.session ?? null).toBeNull()
    identify.mockRestore()
  })

  it('rejects an ambiguous process tree instead of choosing another terminal session', async () => {
    const identify = vi.spyOn(agents.hooks, 'identifyProcessSession')
    await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    procTree.nameByPid.set(1, 'zsh')
    procTree.nameByPid.set(42, 'codex')
    procTree.nameByPid.set(43, 'codex')
    procTree.childrenByPid.set(1, [42, 43])
    terminal.scan('pty-1', 'term', 'codex')
    expect(identify).not.toHaveBeenCalled()
    expect(agents.panels.state('term')?.session ?? null).toBeNull()
    identify.mockRestore()
  })

  it('rejects a late process result after a lifecycle hook identifies the session', async () => {
    let resolve!: (value: { agentId: 'codex'; sessionId: string; cwd: string }) => void
    const identify = vi.spyOn(agents.hooks, 'identifyProcessSession').mockImplementation(() => new Promise((done) => { resolve = done }))
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    procTree.nameByPid.set(1, 'codex')
    terminal.scan('pty-1', 'term', 'codex')
    await post(env, 'codex', { hook_event_name: 'SessionStart', session_id: 'hook-session', cwd: root })
    resolve({ agentId: 'codex', sessionId: 'stale', cwd: root })
    await Promise.resolve()
    expect(agents.panels.state('term')?.session?.sessionId).toBe('hook-session')
    identify.mockRestore()
  })

  it('plants the hook env on spawn and tracks the agent from hooks and presence', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    expect(env.CATE_TERMINAL_ID).toBe('pty-1')
    expect(env.CATE_HOOK_ENDPOINT).toMatch(/^http:\/\/127\.0\.0\.1:\d+$/)
    expect(agents.panels.state('term')).toBeNull()

    terminal.scan('pty-1', 'term', 'claude')
    expect(agents.panels.state('term')).toMatchObject({ present: true, status: 'notRunning', canReceivePrompt: false })

    await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
    expect(agents.panels.state('term')).toMatchObject({
      agentId: 'claude-code',
      agentName: 'Claude Code',
      status: 'running',
      canReceivePrompt: false,
      session: { agentId: 'claude-code', sessionId: 'sess-1', cwd: root },
    })
    expect(agents.busy()).toEqual(['term'])

    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
      await post(env, 'claude-code', { hook_event_name: 'Stop', session_id: 'sess-1', cwd: root })
      expect(agents.panels.state('term')).toMatchObject({ status: 'waitingForInput', canReceivePrompt: true })
      // The notification waits until the wait has lasted (settle.ts).
      expect(notifications).toEqual([])
      await vi.advanceTimersByTimeAsync(AGENT_WAIT_SETTLE_MS)
    } finally {
      vi.useRealTimers()
    }
    // It first reads whether an agent it started still works.
    await vi.waitFor(() => expect(notifications).toEqual([{ kind: 'agent.needsInput', panelId: 'term', title: 'Claude Code needs input', body: 'Claude Code is waiting for your response.' }]))
  })

  it('sends no notification for a wait that the next turn ends within the settle time', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', 'claude')
    await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
      await post(env, 'claude-code', { hook_event_name: 'Stop', session_id: 'sess-1', cwd: root })
      await vi.advanceTimersByTimeAsync(AGENT_WAIT_SETTLE_MS / 2)
      await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
      await vi.advanceTimersByTimeAsync(AGENT_WAIT_SETTLE_MS * 2)
    } finally {
      vi.useRealTimers()
    }
    expect(agents.panels.state('term')).toMatchObject({ status: 'running' })
    expect(notifications).toEqual([])
  })

  it('a hook post that registers the agent pid makes it present before any scan', async () => {
    // A started agent's fast first turn: every hook lands before the first
    // activity scan. The bridge (4243) posts; its parent is the agent.
    procTree.nameByPid.set(4242, 'claude')
    procTree.nameByPid.set(4243, 'sh')
    procTree.childrenByPid.set(4242, [4243])
    const changes: unknown[] = []
    agents.panels.subscribe((change) => changes.push(change.term?.status ?? null))
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })

    await post(env, 'claude-code', { hook_event_name: 'SessionStart', session_id: 'sess-1', cwd: root }, 4243)
    expect(agents.panels.state('term')).toMatchObject({ present: true, status: 'waitingForInput' })
    await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root }, 4243)
    expect(agents.panels.state('term')).toMatchObject({ present: true, status: 'running', canReceivePrompt: false })
    await post(env, 'claude-code', { hook_event_name: 'Stop', session_id: 'sess-1', cwd: root }, 4243)
    expect(agents.panels.state('term')).toMatchObject({ present: true, status: 'waitingForInput', canReceivePrompt: true })
    expect(changes.filter((status, i) => status !== changes[i - 1])).toEqual(['waitingForInput', 'running', 'waitingForInput'])

    // The falling edge still comes from a scan.
    procTree.nameByPid.set(4242, 'zsh')
    terminal.scan('pty-1', 'term')
    expect(agents.panels.state('term')).toMatchObject({ present: false, status: 'finished' })
  })

  it('persists a terminal panel\'s resume stamp and types it back when the panel is restored', async () => {
    const restore = () => terminal.intents.get(TERMINAL_RESTORE_LAUNCH.kind)!(undefined, { cwd: root, panelId: 'term' })
    expect(await restore()).toEqual({})
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    await post(env, 'codex', { hook_event_name: 'SessionStart', session_id: 'sess-1', cwd: root })
    expect(await restore()).toEqual({ input: 'codex resume sess-1' })

    // After a runtime restart, from the file.
    agentTerminals.dispose()
    agentTerminals = createTerminalAgents(agents, terminal.service, { stampsFile, env: () => ({}) })
    expect(JSON.parse(fs.readFileSync(stampsFile, 'utf8')).term).toMatchObject({ agentId: 'codex', sessionId: 'sess-1' })
    expect(await restore()).toEqual({ input: 'codex resume sess-1' })

    // A panel moved to another checkout does not resume the old session.
    doc.set('term', { worktreeId: 'wt-1' })
    expect(await restore()).toEqual({})
  })

  it('clears a finished command\'s resume stamp when its panel continues as a shell', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    await post(env, 'codex', { hook_event_name: 'SessionStart', session_id: 'sess-1', cwd: root })
    const restore = () => terminal.intents.get(TERMINAL_RESTORE_LAUNCH.kind)!(undefined, { cwd: root, panelId: 'term' })
    expect(await restore()).toEqual({ input: 'codex resume sess-1' })
    await terminal.spawn({ terminalId: 'pty-2', panelId: 'term', cwd: root, continueFrom: 'pty-1' })
    expect(await restore()).toEqual({})
  })

  it('displays a restored Codex session and waits for a hook before sending to the PTY', async () => {
    const first = await terminal.spawn({ terminalId: 'old-pty', panelId: 'term', cwd: root })
    await post(first, 'codex', { hook_event_name: 'SessionStart', session_id: 'saved-session', cwd: root })
    agentTerminals.dispose()
    agentTerminals = createTerminalAgents(agents, terminal.service, { stampsFile, env: () => ({}) })
    const identify = vi.spyOn(agents.hooks, 'identifyProcessSession').mockResolvedValue({ agentId: 'codex', sessionId: 'saved-session', cwd: root })
    const env = await terminal.spawn({ terminalId: 'restored-pty', panelId: 'term', cwd: root, launch: TERMINAL_RESTORE_LAUNCH })
    procTree.nameByPid.set(1, 'codex')
    terminal.scan('restored-pty', 'term', 'codex')
    await vi.waitFor(() => expect(agentTerminals.state('term')).toMatchObject({
      status: 'waitingForInput', resumeObserved: true, canReceivePrompt: false, session: { sessionId: 'saved-session' },
    }))
    expect(notifications).toEqual([])
    await expect(agentTerminals.send('term', '/compact')).resolves.toEqual({ ok: false, error: 'agent-busy' })
    expect(terminal.writes).toEqual([])
    // Codex reports the session with its first prompt: the turn follows.
    await post(env, 'codex', { hook_event_name: 'SessionStart', session_id: 'saved-session', cwd: root })
    expect(agentTerminals.state('term')).toMatchObject({ status: 'waitingForInput', canReceivePrompt: false })
    expect(agentTerminals.state('term')?.resumeObserved).toBeUndefined()
    // The next turn is hook-driven; rediscovery cannot turn it idle again.
    await post(env, 'codex', { hook_event_name: 'UserPromptSubmit', session_id: 'saved-session', cwd: root })
    terminal.scan('restored-pty', 'term', 'codex')
    expect(agentTerminals.state('term')).toMatchObject({ status: 'running', canReceivePrompt: false })
    await post(env, 'codex', { hook_event_name: 'Stop', session_id: 'saved-session', cwd: root })
    expect(agentTerminals.state('term')).toMatchObject({ status: 'waitingForInput', canReceivePrompt: true })
    identify.mockRestore()
  })

  it.each(['different-session', 'changed-checkout'])('does not show the resume hint when identity does not match: %s', async (mismatch) => {
    const first = await terminal.spawn({ terminalId: 'old-pty', panelId: 'term', cwd: root })
    await post(first, 'codex', { hook_event_name: 'SessionStart', session_id: 'saved-session', cwd: root })
    agentTerminals.dispose()
    agentTerminals = createTerminalAgents(agents, terminal.service, { stampsFile, env: () => ({}) })
    if (mismatch === 'changed-checkout') doc.set('term', { worktreeId: 'other' })
    const id = mismatch === 'different-session' ? 'different-session' : 'saved-session'
    const identify = vi.spyOn(agents.hooks, 'identifyProcessSession').mockResolvedValue({ agentId: 'codex', sessionId: id, cwd: root })
    await terminal.spawn({ terminalId: 'restored-pty', panelId: 'term', cwd: root, launch: TERMINAL_RESTORE_LAUNCH })
    procTree.nameByPid.set(1, 'codex')
    terminal.scan('restored-pty', 'term', 'codex')
    await vi.waitFor(() => expect(agentTerminals.state('term')?.session?.sessionId).toBe(id))
    expect(agentTerminals.state('term')).toMatchObject({ status: 'notRunning', canReceivePrompt: false })
    identify.mockRestore()
  })

  describe('moving a session to another checkout', () => {
    const OLD = '/repo/old'
    const NEW = '/repo/new'
    const PID = 4242
    const restore = async () => terminal.intents.get(TERMINAL_RESTORE_LAUNCH.kind)!(undefined, { cwd: NEW, panelId: 'term' })
    const bind = (worktreeId: string) => doc.set('term', { worktreeId })
    /** Moves the panel's agent, with the session its stamp names. */
    const move = (checkouts: { from: string; to: string }) =>
      agentTerminals.move('term', { agentId: 'claude-code', agentName: 'Claude Code', ready: true, resumes: true }, checkouts)
    /** The agent in the panel after a turn, its process gone from the system
     *  (no real process has the pid). */
    const open = async (agentId: AgentId, events: string[], pid?: number) => {
      const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: OLD })
      const { command } = AGENT_DEFS[agentId]
      procTree.nameByPid.set(PID, command)
      terminal.scan('pty-1', 'term', command)
      for (const name of events) await post(env, agentId, { hook_event_name: name, session_id: 'sess-1', cwd: OLD }, pid)
      return env
    }

    it.each(['claude-code', 'codex'] as const)('%s at its prompt can move at once', async (agentId) => {
      await open(agentId, ['SessionStart', 'UserPromptSubmit', 'Stop'])
      expect(agentTerminals.movable('term')).toEqual({ agentId, agentName: AGENT_DEFS[agentId].displayName, ready: true, resumes: true })
    })

    it('a working agent, or one waiting for a permission, is not ready', async () => {
      const env = await open('claude-code', ['SessionStart', 'UserPromptSubmit'])
      expect(agentTerminals.movable('term')).toMatchObject({ ready: false })
      await post(env, 'claude-code', { hook_event_name: 'PermissionRequest', session_id: 'sess-1', cwd: OLD, tool_name: 'Bash', tool_input: { command: 'ls' } })
      await post(env, 'claude-code', { hook_event_name: 'Notification', notification_type: 'permission_prompt', session_id: 'sess-1', cwd: OLD })
      expect(agentTerminals.movable('term')).toMatchObject({ ready: false })
    })

    it('nothing moves without an agent, or once it exited', async () => {
      expect(agentTerminals.movable('term')).toBeNull()
      await open('claude-code', ['SessionStart', 'UserPromptSubmit'], PID)
      expect(agentTerminals.movable('term')).not.toBeNull()
      procTree.nameByPid.set(PID, 'zsh')
      terminal.scan('pty-1', 'term')
      expect(agentTerminals.movable('term')).toBeNull()
    })

    it.each(AGENTS)('$displayName without a conversation yet starts anew in the other checkout', async ({ id: agentId, command, displayName }) => {
      vi.spyOn(agents.hooks, 'hooksInstalled').mockResolvedValue(true)
      vi.spyOn(agents.hooks, 'hookTrust').mockResolvedValue('trusted')
      const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: OLD })
      terminal.scan('pty-1', 'term', command)
      if (agentId === 'claude-code') await post(env, agentId, { hook_event_name: 'SessionStart', session_id: 'sess-1', cwd: OLD })
      if (agentId === 'pi') await post(env, agentId, { type: 'session_start', sessionId: 'sess-1', cwd: OLD })
      const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + AGENT_BOOT_MS + 1_000)
      try {
        await vi.waitFor(() => {
          terminal.scan('pty-1', 'term', command)
          expect(agentTerminals.movable('term')).toEqual({ agentId, agentName: displayName, ready: true, resumes: false })
        })
      } finally { clock.mockRestore() }
      const agent = agentTerminals.movable('term')!
      bind('new')
      const launch = agentTerminals.move('term', agent, { from: OLD, to: NEW })
      expect(terminal.intents.get(launch.kind)!(launch.params, { cwd: NEW, panelId: 'term' })).toEqual({ command: agentLaunchCommand(agentId) })
    })

    it.each([
      { agentId: 'opencode', payloads: [{ type: 'session.created', sessionID: 'ses_1', directory: OLD }, { type: 'session.status', sessionID: 'ses_1', status: { type: 'idle' } }] },
      { agentId: 'pi', payloads: [{ type: 'before_agent_start', sessionId: 'ses_1', cwd: OLD }, { type: 'agent_settled', sessionId: 'ses_1', cwd: OLD }] },
    ] as const)('$agentId at its prompt can move at once', async ({ agentId, payloads }) => {
      const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: OLD })
      terminal.scan('pty-1', 'term', AGENT_DEFS[agentId].command)
      for (const payload of payloads) await post(env, agentId, payload)
      expect(agentTerminals.movable('term')).toEqual({ agentId, agentName: AGENT_DEFS[agentId].displayName, ready: true, resumes: true })
    })

    it('has the session relocated before it resumes, and does not resume one that could not be', async () => {
      const relocate = vi.spyOn(agents.hooks, 'relocateSession').mockResolvedValue()
      const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: OLD })
      terminal.scan('pty-1', 'term', 'opencode')
      await post(env, 'opencode', { type: 'session.created', sessionID: 'ses_1', directory: OLD })
      expect(await restore()).toEqual({ input: 'opencode --session ses_1' })
      expect(relocate).not.toHaveBeenCalled()

      bind('new')
      move({ from: OLD, to: NEW })
      terminal.exit('pty-1', 0)
      relocate.mockRejectedValueOnce(new Error('database is locked'))
      expect(await restore()).toEqual({})
      expect(notifications).toEqual([{
        kind: 'runtime.warning', panelId: 'term', title: 'OpenCode could not move to the other worktree',
        body: 'Its session ses_1 is kept. database is locked',
      }])
      // Trust taken away meanwhile: no shell either.
      relocate.mockRejectedValueOnce(new RpcError('untrusted'))
      await expect(restore()).rejects.toMatchObject({ code: 'untrusted' })
      expect(notifications).toHaveLength(1)
      // The next restore tries again.
      expect(await restore()).toEqual({ input: 'opencode --session ses_1' })
      expect(relocate).toHaveBeenLastCalledWith('opencode', 'ses_1', NEW, {})
    })

    it('continues the session there, also after a runtime restart, until a turn makes it an ordinary one', async () => {
      await open('claude-code', ['UserPromptSubmit', 'Stop'])
      bind('new')
      move({ from: OLD, to: NEW })
      terminal.exit('pty-1', 0)
      expect(await restore()).toEqual({ input: 'claude --resume sess-1 --fork-session' })

      agentTerminals.dispose()
      agentTerminals = createTerminalAgents(agents, terminal.service, { stampsFile, env: () => ({}) })
      expect(await restore()).toEqual({ input: 'claude --resume sess-1 --fork-session' })

      const env = await terminal.spawn({ terminalId: 'pty-2', panelId: 'term', cwd: NEW, launch: TERMINAL_RESTORE_LAUNCH })
      // The fork announces its id before it can be resumed: the old one holds.
      await post(env, 'claude-code', { hook_event_name: 'SessionStart', session_id: 'fork', cwd: NEW })
      expect(await restore()).toEqual({ input: 'claude --resume sess-1 --fork-session' })
      await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'fork', cwd: NEW })
      expect(await restore()).toEqual({ input: 'claude --resume fork' })
    })

    it('moved on or back before a turn, it goes to the last checkout and is told of the one it knows', async () => {
      const relocate = vi.spyOn(agents.hooks, 'relocateSession')
      await open('claude-code', ['UserPromptSubmit', 'Stop'])
      bind('new')
      move({ from: OLD, to: NEW })
      bind('third')
      move({ from: NEW, to: '/repo/third' })
      expect(await restore()).toEqual({ input: 'claude --resume sess-1 --fork-session' })
      bind('old')
      move({ from: '/repo/third', to: OLD })
      expect(await restore()).toEqual({ input: 'claude --resume sess-1 --fork-session' })
      expect(relocate.mock.calls.map(([, , to]) => to)).toEqual(['/repo/third', OLD])
      // Where its conversation is from: nothing to tell.
      terminal.exit('pty-1', 0)
      const env = await terminal.spawn({ terminalId: 'pty-2', panelId: 'term', cwd: OLD, launch: TERMINAL_RESTORE_LAUNCH })
      expect(await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'fork', cwd: OLD })).not.toContain('moved to another checkout')
    })

    it('resumes only once the old process is gone', async () => {
      let alive = true
      const kill = vi.spyOn(process, 'kill').mockImplementation(() => {
        if (alive) return true
        throw Object.assign(new Error('gone'), { code: 'ESRCH' })
      })
      try {
        await open('claude-code', ['UserPromptSubmit', 'Stop'], PID)
        bind('new')
        move({ from: OLD, to: NEW })
        terminal.exit('pty-1', 0)
        let resolved = false
        kill.mockClear()
        const launch = restore().then((plan) => { resolved = true; return plan })
        await vi.waitFor(() => expect(kill.mock.calls.length).toBeGreaterThan(1))
        expect(resolved).toBe(false)
        alive = false
        await expect(launch).resolves.toEqual({ input: 'claude --resume sess-1 --fork-session' })
      } finally { kill.mockRestore() }
    })

    it('tells the agent of the move with its first prompt only', async () => {
      await open('claude-code', ['UserPromptSubmit', 'Stop'])
      bind('new')
      move({ from: OLD, to: NEW })
      terminal.exit('pty-1', 0)
      const env = await terminal.spawn({ terminalId: 'pty-2', panelId: 'term', cwd: NEW, launch: TERMINAL_RESTORE_LAUNCH })
      const submit = () => post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'fork', cwd: NEW })
      const first = JSON.parse(await submit()).hookSpecificOutput.additionalContext
      expect(first).toContain(`It worked in ${OLD} and now works in ${NEW}`)
      // Relation context still goes along.
      expect(first).toContain('Browser')
      expect(await submit()).not.toContain('moved to another checkout')
    })

    it('does not tell another agent started in the panel', async () => {
      await open('claude-code', ['UserPromptSubmit', 'Stop'])
      bind('new')
      move({ from: OLD, to: NEW })
      terminal.exit('pty-1', 0)
      const env = await terminal.spawn({ terminalId: 'pty-2', panelId: 'term', cwd: NEW, launch: TERMINAL_RESTORE_LAUNCH })
      await post(env, 'claude-code', { hook_event_name: 'SessionStart', session_id: 'fork', cwd: NEW }, PID)
      procTree.nameByPid.set(PID, 'zsh')
      terminal.scan('pty-2', 'term')
      expect(await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'other', cwd: NEW })).not.toContain('moved to another checkout')
    })
  })

  it('resolves a start launch to the canonical argv', async () => {
    expect(await terminal.intents.get(AGENT_LAUNCH.start)!({ agentId: 'opencode' }, { cwd: root, panelId: 'w' }))
      .toEqual({ command: { executable: 'opencode', args: [] } })
    expect(() => terminal.intents.get(AGENT_LAUNCH.start)!({ agentId: '/bin/sh' }, { cwd: root, panelId: 'w' })).toThrow()
  })

  it('sends a prompt only to an agent at its prompt, as a bracketed paste and Enter', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    await expect(agentTerminals.send('term', 'hello')).resolves.toEqual({ ok: false, error: 'agent-not-running' })
    terminal.scan('pty-1', 'term', 'claude')
    await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
    await expect(agentTerminals.send('term', 'hello')).resolves.toEqual({ ok: false, error: 'agent-busy' })
    await post(env, 'claude-code', { hook_event_name: 'Stop', session_id: 'sess-1', cwd: root })
    // Explicitly request a one-shot send after the initial automatic delivery.
    doc.document.setRelationContextMode('term', 'once')
    doc.modes.delete('term')

    const sent = agentTerminals.send('term', 'line one\nline two')
    await vi.waitFor(() => expect(terminal.writes).toEqual([
      { id: 'pty-1', data: '\x1b[200~line one\rline two\x1b[201~' },
      { id: 'pty-1', data: '\r' },
    ]))
    // The agent's submit hook takes the one-shot relation context, and its
    // response disarms it and turn-start confirms the send.
    expect(doc.modes.get('term')).toBeUndefined()
    const output = await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
    expect(JSON.parse(output).hookSpecificOutput.additionalContext).toContain('Browser')
    expect(doc.modes.get('term')).toBe('off')
    await expect(sent).resolves.toEqual({ ok: true })
  })

  it('saves the connected editors before the prompt goes, and sends it even when one is in conflict', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', 'claude')
    await post(env, 'claude-code', { hook_event_name: 'SessionStart', session_id: 'sess-1', cwd: root })
    let refuse!: () => void
    const flush = vi.fn((_panelId: string) => new Promise<void>((_resolve, reject) => { refuse = () => reject(new RpcError('conflict', 'Could not sync')) }))
    flushConnected = flush
    const sent = agentTerminals.send('term', 'hello')
    await vi.waitFor(() => expect(flush).toHaveBeenCalledWith('term'))
    expect(terminal.writes).toEqual([])
    refuse()
    await vi.waitFor(() => expect(terminal.writes.map((write) => write.data)).toEqual(['\x1b[200~hello\x1b[201~', '\r']))
    await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
    await expect(sent).resolves.toEqual({ ok: true })
  })

  it('sends Enter only once the program answered the paste', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', 'claude')
    await post(env, 'claude-code', { hook_event_name: 'SessionStart', session_id: 'sess-1', cwd: root })
    terminal.program.echo = false
    const sent = agentTerminals.send('term', 'hello')
    await vi.waitFor(() => expect(terminal.writes).toEqual([{ id: 'pty-1', data: '\x1b[200~hello\x1b[201~' }]))
    terminal.output('pty-2', 'another terminal')
    await new Promise((resolve) => setTimeout(resolve, 20))
    expect(terminal.writes).toHaveLength(1)
    terminal.output('pty-1', 'hello')
    await vi.waitFor(() => expect(terminal.writes.at(-1)).toEqual({ id: 'pty-1', data: '\r' }))
    await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
    await expect(sent).resolves.toEqual({ ok: true })
  })

  it.each(['claude-code'] as const)('%s gives attachments to the submit hook, never typing their paths', async (agentId) => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', AGENT_DEFS[agentId].command)
    await post(env, agentId, { hook_event_name: 'SessionStart', session_id: 'sess-1', cwd: root })
    const sent = agentTerminals.send('term', '', ['/data/photo.jpg'])
    await vi.waitFor(() => expect(terminal.writes).toHaveLength(2))
    expect(terminal.writes[0].data).toBe(`\x1b[200~${ATTACHMENTS_ONLY_PROMPT}\x1b[201~`)
    const output = JSON.parse(await post(env, agentId, { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root }))
    const context = output.hookSpecificOutput.additionalContext
    expect(context).toContain('Browser')
    expect(context).toContain('- /data/photo.jpg')
    await expect(sent).resolves.toEqual({ ok: true })
    // The turn took them: the next prompt goes without.
    await post(env, agentId, { hook_event_name: 'Stop', session_id: 'sess-1', cwd: root })
    const next = await post(env, agentId, { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
    expect(next).not.toContain('photo.jpg')
  })

  it('drops attachments of a prompt the agent did not take', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', 'claude')
    await post(env, 'claude-code', { hook_event_name: 'SessionStart', session_id: 'sess-1', cwd: root })
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
      const sent = agentTerminals.send('term', '/compact', ['/data/photo.jpg'])
      await vi.waitFor(() => expect(terminal.writes).toHaveLength(2))
      // With attachments a slash-looking prompt still has to start a turn.
      await vi.advanceTimersByTimeAsync(10_000)
      await expect(sent).resolves.toMatchObject({ ok: false, error: expect.stringMatching(/^agent-prompt-not-taken/) })
    } finally {
      vi.useRealTimers()
    }
    const output = await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
    expect(output).not.toContain('photo.jpg')
  })


  it('fails a send whose prompt starts no turn (a dialog took the Enter)', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', 'claude')
    await post(env, 'claude-code', { hook_event_name: 'SessionStart', session_id: 'sess-1', cwd: root })
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
      const sent = agentTerminals.send('term', 'hello')
      await vi.waitFor(() => expect(terminal.writes).toHaveLength(2))
      await vi.advanceTimersByTimeAsync(10_000)
      await expect(sent).resolves.toMatchObject({ ok: false, error: expect.stringMatching(/^agent-prompt-not-taken/) })
    } finally {
      vi.useRealTimers()
    }
  })

  it('counts a turn someone else\'s Enter started as taking the prompt being sent', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', 'claude')
    await post(env, 'claude-code', { hook_event_name: 'SessionStart', session_id: 'sess-1', cwd: root })
    expect(agents.send('term', 'look at /data/photo.jpg')).toMatchObject({ state: 'sending' })
    await vi.waitFor(() => expect(terminal.writes).toHaveLength(2))
    // The Enter was lost; the person presses it on another client. The CLI
    // writes the prompt its own way, so nothing matches its text.
    terminal.service.write('pty-1', '\r')
    await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root, prompt: '[Image #1]' })
    await vi.waitFor(() => expect(agents.prompts.of('term')).toEqual([]))
  })

  it('keeps a prompt that started no turn as failed, typing nothing over it until a turn starts', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', 'claude')
    await post(env, 'claude-code', { hook_event_name: 'SessionStart', session_id: 'sess-1', cwd: root })
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
      agents.send('term', 'hello')
      agents.send('term', 'next')
      await vi.waitFor(() => expect(terminal.writes).toHaveLength(2))
      await vi.advanceTimersByTimeAsync(10_000)
      await vi.waitFor(() => expect(agents.prompts.of('term')).toMatchObject([
        { text: 'hello', state: 'failed', error: expect.stringMatching(/^agent-prompt-not-taken/) },
        { text: 'next', state: 'queued' },
      ]))
      expect(terminal.writes).toHaveLength(2)
    } finally {
      vi.useRealTimers()
    }
    // Enter pressed late, in the terminal: what sat in the input went.
    await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
    await vi.waitFor(() => expect(agents.prompts.of('term')).toMatchObject([{ text: 'next', state: 'queued' }]))
    // The turn ends: the queue goes on.
    await post(env, 'claude-code', { hook_event_name: 'Stop', session_id: 'sess-1', cwd: root })
    await vi.waitFor(() => expect(agents.prompts.of('term')).toMatchObject([{ text: 'next', state: 'sending' }]))
  })

  it('does not wait for a turn after a slash command, which may start none', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', 'claude')
    await post(env, 'claude-code', { hook_event_name: 'SessionStart', session_id: 'sess-1', cwd: root })
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
      const sent = agentTerminals.send('term', '/compact')
      await vi.waitFor(() => expect(terminal.writes).toHaveLength(2))
      await vi.advanceTimersByTimeAsync(10_000)
      await expect(sent).resolves.toEqual({ ok: true })
    } finally {
      vi.useRealTimers()
    }
  })

  it('flags an agent running without Cate hooks until one of its hooks arrives', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', 'claude')
    await vi.waitFor(() => expect(agents.panels.state('term')).toMatchObject({ agentId: 'claude-code', hooksMissing: true }), { timeout: 5_000 })

    await post(env, 'claude-code', { hook_event_name: 'SessionStart', session_id: 'sess-1', cwd: root })
    expect(agents.panels.state('term')).not.toHaveProperty('hooksMissing')
  })

  it('does not flag an agent whose hook files are installed where it runs', async () => {
    mkdirSync(path.join(root, '.claude'), { recursive: true })
    await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    expect(await agents.hooks.hooksInstalled(root, 'claude-code')).toBe(true)
    terminal.scan('pty-1', 'term', 'claude')
    await new Promise((resolve) => setTimeout(resolve, 300))
    expect(agents.panels.state('term')).toMatchObject({ agentId: 'claude-code', present: true })
    expect(agents.panels.state('term')).not.toHaveProperty('hooksMissing')
  })

  it('answers a native submit hook with the relation context and disarms a one-shot context', async () => {
    doc.document.setRelationContextMode('term', 'once')
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    const output = await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
    expect(JSON.parse(output).hookSpecificOutput.additionalContext).toContain('Browser')
    expect(doc.modes.get('term')).toBe('off')
  })

  it.each(Object.values(AGENT_DEFS).filter((agent) => agent.promptContextHook).map((agent) => agent.id))(
    '%s injects Auto once, re-arms on a deferred session switch, and respects Off', async (agentId) => {
      const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
      const submit = async (sessionId: string) => {
        if (AGENT_DEFS[agentId].promptContextHook === 'endpoint') {
          const payload = agentId === 'pi'
            ? { type: 'before_agent_start', sessionId }
            : { type: 'session.status', sessionID: sessionId, status: { type: 'busy' } }
          await post(env, agentId, payload)
          return (await fetch(`${env.CATE_HOOK_ENDPOINT}/prompt-context`, {
            method: 'POST',
            headers: { 'content-type': 'application/json', authorization: `Bearer ${env.CATE_HOOK_TOKEN}` },
            body: JSON.stringify({ agentId, terminalId: env.CATE_TERMINAL_ID, sessionId }),
          })).text()
        }
        return post(env, agentId, { hook_event_name: 'UserPromptSubmit', session_id: sessionId, cwd: root })
      }
      expect(await submit('a')).toContain('Browser')
      expect(doc.modes.size).toBe(0)
      expect(agents.promptContext.pending('term')).toBe(false)
      expect(await submit('a')).toBe('')
      // The very first submit carrying the new identity must get the context.
      expect(await submit('b')).toContain('Browser')
      expect(await submit('b')).toBe('')
      doc.document.setRelationContextMode('term', 'off')
      expect(await submit('c')).toBe('')
      doc.document.setRelationContextMode('term', 'once')
      expect(await submit('c')).toContain('Browser')
      expect(doc.modes.get('term')).toBe('off')
      expect(await submit('c')).toBe('')
      doc.document.setRelationContextMode('term', 'always')
      expect(await submit('c')).toContain('Browser')
      expect(await submit('c')).toContain('Browser')
    },
  )

  it('publishes re-armed context on a same-session conversation-tree reset', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', 'pi')
    await post(env, 'pi', { type: 'session_start', sessionId: 'a' })
    await post(env, 'pi', { type: 'before_agent_start', sessionId: 'a' })
    await fetch(`${env.CATE_HOOK_ENDPOINT}/prompt-context`, {
      method: 'POST',
      headers: { 'content-type': 'application/json', authorization: `Bearer ${env.CATE_HOOK_TOKEN}` },
      body: JSON.stringify({ agentId: 'pi', terminalId: env.CATE_TERMINAL_ID, sessionId: 'a' }),
    })
    await post(env, 'pi', { type: 'agent_settled', sessionId: 'a' })
    expect(agents.panels.state('term')?.contextPending).toBe(false)
    const changes = vi.fn()
    const stop = agents.panels.subscribe(changes)
    await post(env, 'pi', { type: 'session_tree', sessionId: 'a', leafId: 'branch' })
    expect(changes).toHaveBeenCalledWith(expect.objectContaining({ term: expect.objectContaining({ contextPending: true }) }))
    stop()
  })

  it('keeps context pending when a send is refused before a submit hook', async () => {
    await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    await expect(agentTerminals.send('term', 'hello')).resolves.toMatchObject({ ok: false })
    expect(agents.promptContext.pending('term')).toBe(true)
    expect(agents.promptContext.sentAt('term')).toBeUndefined()
  })

  it('applies the agent session title to the panel and reads its conversation', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
    await vi.waitFor(() => expect(doc.titles).toEqual([{ panelId: 'term', title: 'Fix login bug' }]))
    await expect(agentTerminals.conversation('term')).resolves.toEqual({
      session: { agentId: 'claude-code', sessionId: 'sess-1', cwd: root },
      messages: [{ role: 'user', text: 'hi' }],
    })
  })

  it('clears the watched conversation after /clear rotates the hook session without a new transcript', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', 'claude')
    await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
    const seen: AgentConversation[] = []
    const stop = agents.conversations.watch('term', (next) => seen.push(next))
    await vi.waitFor(() => expect(seen.at(-1)?.messages).toEqual([{ role: 'user', text: 'hi' }]))
    const read = vi.spyOn(agents.hooks, 'readConversation').mockResolvedValue(null)
    await post(env, 'claude-code', { hook_event_name: 'SessionEnd', session_id: 'sess-1', cwd: root })
    await post(env, 'claude-code', { hook_event_name: 'SessionStart', session_id: 'sess-2', source: 'clear', cwd: root })
    await vi.waitFor(() => {
      expect(agents.panels.state('term')?.session?.sessionId).toBe('sess-2')
      expect(seen.at(-1)?.messages).toEqual([])
      expect(seen.at(-1)?.steps).toEqual([])
    })
    read.mockRestore()
    stop()
  })

  it('forgets the terminal when its PTY exits and reports the exit per panel', async () => {
    const exits: Array<[string, number]> = []
    agentTerminals.onExit((panelId, code) => exits.push([panelId, code]))
    const changes = vi.fn()
    agents.panels.subscribe(changes)
    await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', 'claude')
    expect(agents.panels.state('term')).not.toBeNull()
    terminal.exit('pty-1', 0)
    expect(exits).toEqual([['term', 0]])
    expect(agentTerminals.terminalOf('term')).toBeNull()
    expect(agents.panels.state('term')).toBeNull()
    expect(changes).toHaveBeenLastCalledWith({ term: null })
  })
})

/** Native hook payloads for a turn start, file edit (announced first by the
 *  CLIs that announce tool calls), and shell completion. */
const TOOL_POSTS: Record<AgentId, {
  start: Record<string, unknown>
  editStart?: Record<string, unknown>
  edit: (file: string) => Record<string, unknown>
  shell: (command: string) => Record<string, unknown>
}> = {
  'claude-code': {
    start: { hook_event_name: 'UserPromptSubmit', session_id: 's' },
    editStart: { hook_event_name: 'PreToolUse', session_id: 's', tool_use_id: 'e', tool_name: 'Edit', tool_input: {} },
    edit: (file) => ({ hook_event_name: 'PostToolUse', session_id: 's', tool_use_id: 'e', tool_name: 'Edit', tool_input: { file_path: file, old_string: 'before', new_string: 'after' }, tool_response: {} }),
    shell: (command) => ({ hook_event_name: 'PostToolUse', session_id: 's', tool_use_id: 'b', tool_name: 'Bash', tool_input: { command, description: 'Run it' }, tool_response: { stdout: '', stderr: '' } }),
  },
  codex: {
    start: { hook_event_name: 'UserPromptSubmit', session_id: 's', turn_id: 't' },
    editStart: { hook_event_name: 'PreToolUse', session_id: 's', turn_id: 't', tool_use_id: 'e', tool_name: 'apply_patch', tool_input: {} },
    edit: (file) => ({ hook_event_name: 'PostToolUse', session_id: 's', turn_id: 't', tool_use_id: 'e', tool_name: 'apply_patch', tool_input: { command: `*** Begin Patch\n*** Update File: ${file}\n@@\n-before\n+after\n*** End Patch` }, tool_response: 'Success.' }),
    shell: (command) => ({ hook_event_name: 'PostToolUse', session_id: 's', turn_id: 't', tool_use_id: 'b', tool_name: 'Bash', tool_input: { command }, tool_response: '' }),
  },
  pi: {
    start: { type: 'before_agent_start', sessionId: 's' },
    edit: (file) => ({ type: 'tool_execution_end', sessionId: 's', toolCallId: 'e', toolName: 'edit', input: { path: file, oldText: 'before', newText: 'after' }, result: {} }),
    shell: (command) => ({ type: 'tool_execution_end', sessionId: 's', toolCallId: 'b', toolName: 'bash', input: { command }, result: {} }),
  },
  opencode: {
    start: { type: 'session.status', sessionID: 's', status: { type: 'busy' } },
    edit: (file) => ({ type: 'message.part.updated', sessionID: 's', part: { type: 'tool', tool: 'edit', callID: 'e', state: { status: 'completed', input: { filePath: file, oldString: 'before', newString: 'after' }, metadata: {} } } }),
    shell: (command) => ({ type: 'message.part.updated', sessionID: 's', part: { type: 'tool', tool: 'bash', callID: 'b', state: { status: 'completed', input: { command, description: 'Run it' }, metadata: {} } } }),
  },
}

describe('terminal agents steps', () => {
  it.each(Object.keys(AGENT_DEFS) as AgentId[])('%s publishes changed lines while the turn is still running', async (agentId) => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    const processName = AGENT_DEFS[agentId].command
    procTree.nameByPid.set(1, processName)
    terminal.scan('pty-1', 'term', processName)
    const onChange = vi.fn()
    const stop = agents.panels.subscribe(onChange)
    try {
      await post(env, agentId, { ...TOOL_POSTS[agentId].start, cwd: root })
      expect(agents.panels.state('term')?.status).toBe('running')
      const editStart = TOOL_POSTS[agentId].editStart
      if (editStart) await post(env, agentId, editStart)
      snapshots.push('diff --git a/target.txt b/target.txt\n--- a/target.txt\n+++ b/target.txt\n@@ -1 +1 @@\n-before\n+after\n')
      await post(env, agentId, TOOL_POSTS[agentId].edit(path.join(fs.realpathSync.native(root), 'target.txt')))
      await vi.waitFor(() => expect(onChange).toHaveBeenCalledWith({
        term: expect.objectContaining({ status: 'running', changedLines: { additions: 1, deletions: 1 } }),
      }))
    } finally { stop() }
  })

  it.each(Object.keys(TOOL_POSTS) as AgentId[])('%s: a completed edit and command are steps of the panel, named the same way', async (agentId) => {
    const steps: Array<[string, AgentStep]> = []
    agentTerminals.onStep((panelId, step) => steps.push([panelId, step]))
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    // CLIs report paths in the canonical checkout (macOS's /var is /private/var).
    await post(env, agentId, TOOL_POSTS[agentId].edit(path.join(fs.realpathSync.native(root), 'src', 'created.txt')))
    await post(env, agentId, TOOL_POSTS[agentId].shell('npm test -- --run\nsecond line'))
    expect(steps.map(([panelId, step]) => [panelId, step.subject])).toEqual([
      ['term', 'src/created.txt'],
      ['term', 'npm test -- --run'],
    ])
    expect(steps.every(([, step]) => step.tool && !Number.isNaN(Date.parse(step.at)))).toBe(true)
  })

  it('a call the CLI says failed is still a step', async () => {
    const steps: AgentStep[] = []
    agentTerminals.onStep((_panelId, step) => steps.push(step))
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    const file = path.join(fs.realpathSync(root), 'failed.txt')
    // Each CLI's own failure spelling, where it has one.
    await post(env, 'claude-code', { ...TOOL_POSTS['claude-code'].edit(file), hook_event_name: 'PostToolUseFailure', error: 'denied by the file system' })
    expect(steps.map((step) => step.subject)).toEqual(['failed.txt'])
  })

  it('a post for another terminal, or without a valid token, is no step', async () => {
    const steps: AgentStep[] = []
    agentTerminals.onStep((_panelId, step) => steps.push(step))
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    await post({ ...env, CATE_HOOK_TOKEN: 'forged' }, 'claude-code', TOOL_POSTS['claude-code'].shell('ls'))
    await post({ ...env, CATE_TERMINAL_ID: 'pty-unknown' }, 'claude-code', TOOL_POSTS['claude-code'].shell('ls'))
    expect(steps).toEqual([])
  })

  it('a panel\'s conversation carries its steps as they come', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
    const seen: AgentStep[][] = []
    const stop = agents.conversations.watch('term', (conversation) => { seen.push(conversation.steps) })
    await vi.waitFor(() => expect(seen.length).toBeGreaterThan(0))
    await post(env, 'claude-code', { ...TOOL_POSTS['claude-code'].shell('npm test'), session_id: 'sess-1' })
    await vi.waitFor(() => expect(seen.at(-1)?.map((step) => step.subject)).toEqual(['npm test']))
    stop()
  })
})

describe('terminal agentTerminals over the terminal service', () => {
  // As node-pty: a killed PTY reports its exit later, not inside kill().
  const latePty = (): PtySpawner => () => {
    const exits: Array<(e: { exitCode: number }) => void> = []
    const pty: PtyProcess = {
      pid: 4242,
      process: 'sh',
      onData: () => {},
      onExit: (listener) => { exits.push(listener) },
      write: () => {},
      resize: () => {},
      kill: () => { setTimeout(() => { for (const listener of exits) listener({ exitCode: 0 }) }, 0) },
      pause: () => {},
      resume: () => {},
    }
    return pty
  }
  const service = (spawnPty: PtySpawner) => createTerminalService({
    root,
    logDir: path.join(root, 'logs'),
    trust: { isTrusted: () => true, requireTrusted: () => {} },
    settings: { getAll: () => ({ defaultShellPath: '' }), subscribe: () => () => {} },
    log: createLogger('test'),
    env: () => ({ PATH: '/usr/bin' }),
    spawnPty,
    resolveShell: () => ({ path: '/bin/sh', args: [] }),
    signalGroup: () => {},
  })

  it('forgets a terminal that was closed', async () => {
    const terminals = service(latePty())
    agentTerminals.dispose()
    agentTerminals = createTerminalAgents(agents, terminals, { stampsFile, env: () => ({}) })
    const { id } = await terminals.spawn({ cols: 80, rows: 24, panelId: 'term' })
    expect(agentTerminals.terminalOf('term')).toBe(id)
    terminals.close(id)
    await new Promise((r) => setTimeout(r, 10))
    expect(agentTerminals.terminalOf('term')).toBeNull()
    await terminals.shutdown()
  })

  it('forgets a terminal whose spawn failed', async () => {
    const terminals = service(() => { throw new Error('posix_spawnp failed') })
    agentTerminals.dispose()
    agentTerminals = createTerminalAgents(agents, terminals, { stampsFile, env: () => ({}) })
    await expect(terminals.spawn({ cols: 80, rows: 24, panelId: 'term' })).rejects.toThrow()
    expect(agentTerminals.terminalOf('term')).toBeNull()
    await expect(agentTerminals.send('term', 'hello')).resolves.toEqual({ ok: false, error: 'agent-not-running' })
    await terminals.shutdown()
  })
})

// PTY input and agent hooks share one ordered status stream.
describe('terminal agentTerminals input and hook ordering', () => {
  const fixtures = [
    { agentId: 'codex', start: { hook_event_name: 'UserPromptSubmit' }, wait: { hook_event_name: 'PermissionRequest' } },
    { agentId: 'claude-code', start: { hook_event_name: 'UserPromptSubmit' }, wait: { hook_event_name: 'PermissionRequest' } },
    { agentId: 'opencode', start: { type: 'session.status', status: { type: 'busy' } }, wait: { type: 'permission.asked' } },
    { agentId: 'pi', start: { type: 'before_agent_start' }, wait: { type: 'ui_prompt_start', title: 'Allow command?' } },
  ] as const
  const ids = { session_id: 'session', sessionId: 'session', sessionID: 'session' }
  const status = () => agents.panels.state('term')?.status

  // The agent process a hook post names: presence registers it from the post.
  const AGENT_PID = 4242
  async function setup() {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    return async (agentId: AgentId, payload: Record<string, unknown>) => {
      procTree.nameByPid.set(AGENT_PID, AGENT_DEFS[agentId].command)
      const output = await post(env, agentId, { ...ids, ...payload }, AGENT_PID)
      terminal.scan('pty-1', 'term', 'node')
      return output
    }
  }

  it('covers every CLI agent', async () => {
    const { AGENTS } = await import('../contract')
    expect(fixtures.map((f) => f.agentId).sort()).toEqual(AGENTS.map((a) => a.id).sort())
  })

  it.each(fixtures)('$agentId stays running after an approval answered at the terminal', async ({ agentId, start, wait }) => {
    const send = await setup()
    await send(agentId, start)
    expect(status()).toBe('running')
    await send(agentId, wait)
    // Codex and Claude PermissionRequest is a check (an automatic reviewer
    // may answer it), so the turn keeps running.
    expect(status()).toBe(agentId === 'codex' || agentId === 'claude-code' ? 'running' : 'waitingForInput')
    terminal.service.write('pty-1', '\r')
    expect(status()).toBe('running')
    terminal.scan('pty-1', 'term', 'node')
    expect(status()).toBe('running') // no PostToolUse; the command still runs
  })

  it('does not resume for typing or navigation', async () => {
    const send = await setup()
    await send('codex', { hook_event_name: 'UserPromptSubmit' })
    await send('codex', { hook_event_name: 'PermissionRequest' })
    terminal.service.write('pty-1', 'some text')
    terminal.service.write('pty-1', '\x1b[B')
    expect(status()).toBe('running')
  })

  it('an Enter in an idle agent stays idle', async () => {
    const send = await setup()
    await send('codex', { hook_event_name: 'SessionStart' })
    terminal.service.write('pty-1', 'private input\r')
    expect(status()).toBe('waitingForInput')
  })

  it('a reused terminal id must prove its agent again', async () => {
    const send = await setup()
    await send('codex', { hook_event_name: 'UserPromptSubmit' })
    terminal.exit('pty-1', 0)
    await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.service.write('pty-1', '\r')
    expect(agents.panels.state('term')).toBeNull()
  })

  it('interrupts with the CLI\'s own keys', async () => {
    const send = await setup()
    await expect(agentTerminals.interrupt('term')).resolves.toEqual({ ok: false, error: 'agent-not-running' })
    await send('codex', { hook_event_name: 'UserPromptSubmit' })
    await expect(agentTerminals.interrupt('term')).resolves.toEqual({ ok: true })
    expect(terminal.writes.at(-1)).toEqual({ id: 'pty-1', data: '\x03' })
  })

  it('presses opencode\'s Esc twice, the second confirming the first', async () => {
    const send = await setup()
    await send('opencode', { type: 'session.status', status: { type: 'busy' } })
    const before = terminal.writes.length
    await expect(agentTerminals.interrupt('term')).resolves.toEqual({ ok: true })
    expect(terminal.writes.slice(before)).toEqual([{ id: 'pty-1', data: '\x1b' }, { id: 'pty-1', data: '\x1b' }])
  })
})

// `cate agent send` as the terminal agents carry it out: a prompt is typed
// once the agent can take one, and taken when its turn starts.
describe('terminal agents: a prompt on its way', () => {
  const fixtures = [
    { agentId: 'codex', start: { hook_event_name: 'UserPromptSubmit' }, end: { hook_event_name: 'Stop' } },
    { agentId: 'claude-code', start: { hook_event_name: 'UserPromptSubmit' }, end: { hook_event_name: 'Stop' } },
    { agentId: 'opencode', start: { type: 'session.status', status: { type: 'busy' } }, end: { type: 'session.status', status: { type: 'idle' } } },
    { agentId: 'pi', start: { type: 'before_agent_start' }, end: { type: 'agent_settled' } },
  ] as const
  type Fixture = typeof fixtures[number]
  const ids = { session_id: 'session', sessionId: 'session', sessionID: 'session' }
  const AGENT_PID = 4242
  const SUBMIT_CONFIRM_MS = 10_000
  const prompts = () => agents.prompts.of('term').map((prompt) => `${prompt.text}:${prompt.state}`)
  /** What was typed: each prompt's paste, without its Enter. */
  const typed = () => terminal.writes.filter((write) => write.data !== '\r').map((write) => write.data.replace(/^\x1b\[200~|\x1b\[201~$/g, ''))

  /** An agent at its prompt after one turn of its own: its hooks proved
   *  themselves. Returns its hook poster. */
  async function idleAgent({ agentId, start, end }: Fixture) {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    const hook = async (payload: Record<string, unknown>) => {
      procTree.nameByPid.set(AGENT_PID, AGENT_DEFS[agentId].command)
      await post(env, agentId, { ...ids, ...payload }, AGENT_PID)
      terminal.scan('pty-1', 'term', 'node')
    }
    await hook(start)
    await hook(end)
    expect(agents.panels.state('term')).toMatchObject({ status: 'waitingForInput', canReceivePrompt: true })
    terminal.writes.length = 0
    return { start: () => hook(start), end: () => hook(end) }
  }

  it.each(fixtures)('$agentId: a prompt is taken when its turn starts', async (fixture) => {
    const agent = await idleAgent(fixture)
    expect(agents.send('term', 'do it')).toMatchObject({ state: 'sending' })
    await vi.waitFor(() => expect(terminal.writes.map((write) => write.data)).toEqual(['\x1b[200~do it\x1b[201~', '\r']))
    await agent.start()
    await vi.waitFor(() => expect(prompts()).toEqual([]))
  })

  it.each(fixtures)('$agentId: a prompt that starts no turn is failed, and holds the prompts after it', async (fixture) => {
    await idleAgent(fixture)
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
      agents.send('term', 'lost')
      agents.send('term', 'next')
      await vi.waitFor(() => expect(typed()).toEqual(['lost']))
      await vi.advanceTimersByTimeAsync(SUBMIT_CONFIRM_MS)
      await vi.waitFor(() => expect(agents.prompts.of('term')).toMatchObject([
        { text: 'lost', state: 'failed', error: expect.stringMatching(/^agent-prompt-not-taken/) },
        { text: 'next', state: 'queued' },
      ]))
      // Its text may still be in the input: nothing is typed over it.
      await vi.advanceTimersByTimeAsync(SUBMIT_CONFIRM_MS)
      expect(typed()).toEqual(['lost'])
    } finally {
      vi.useRealTimers()
    }
  })

  it.each(fixtures)('$agentId: a turn that starts after the timeout takes the failed prompt, and the queue goes on in order', async (fixture) => {
    const agent = await idleAgent(fixture)
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
      agents.send('term', 'late')
      agents.send('term', 'two')
      agents.send('term', 'three')
      await vi.waitFor(() => expect(typed()).toEqual(['late']))
      await vi.advanceTimersByTimeAsync(SUBMIT_CONFIRM_MS)
      await vi.waitFor(() => expect(prompts()).toEqual(['late:failed', 'two:queued', 'three:queued']))
    } finally {
      vi.useRealTimers()
    }
    await agent.start()
    expect(prompts()).toEqual(['two:queued', 'three:queued'])
    await agent.end()
    await vi.waitFor(() => expect(typed()).toEqual(['late', 'two']))
    await agent.start()
    await vi.waitFor(() => expect(prompts()).toEqual(['three:queued']))
    await agent.end()
    await vi.waitFor(() => expect(typed()).toEqual(['late', 'two', 'three']))
    await agent.start()
    await vi.waitFor(() => expect(prompts()).toEqual([]))
  })

  it.each(fixtures)('$agentId: prompts sent while it works wait, in order, and go one per turn', async (fixture) => {
    const agent = await idleAgent(fixture)
    await agent.start()
    for (const text of ['one', 'two', 'three']) agents.send('term', text)
    expect(prompts()).toEqual(['one:queued', 'two:queued', 'three:queued'])
    expect(typed()).toEqual([])
    for (const [index, text] of ['one', 'two', 'three'].entries()) {
      await agent.end()
      await vi.waitFor(() => expect(typed()).toEqual(['one', 'two', 'three'].slice(0, index + 1)))
      expect(prompts()[0]).toBe(`${text}:sending`)
      await agent.start()
      await vi.waitFor(() => expect(prompts()[0]).not.toBe(`${text}:sending`))
    }
    expect(prompts()).toEqual([])
  })

  it('a failed prompt withdrawn, and sent again, goes out', async () => {
    const agent = await idleAgent(fixtures[0])
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    let failed: string
    try {
      failed = agents.send('term', 'retry me').id
      agents.send('term', 'after')
      await vi.waitFor(() => expect(typed()).toEqual(['retry me']))
      await vi.advanceTimersByTimeAsync(SUBMIT_CONFIRM_MS)
      await vi.waitFor(() => expect(prompts()).toEqual(['retry me:failed', 'after:queued']))
    } finally {
      vi.useRealTimers()
    }
    // Withdrawn: the next one goes, and the retry waits behind it.
    expect(agents.withdraw('term', failed)).toEqual({ prompt: 'retry me', attachments: [] })
    await vi.waitFor(() => expect(typed()).toEqual(['retry me', 'after']))
    agents.send('term', 'retry me')
    expect(prompts()).toEqual(['after:sending', 'retry me:queued'])
    await agent.start()
    await agent.end()
    await vi.waitFor(() => expect(typed()).toEqual(['retry me', 'after', 'retry me']))
    await agent.start()
    await vi.waitFor(() => expect(prompts()).toEqual([]))
  })

  it('an interrupt while a prompt is on its way leaves it failed until withdrawn', async () => {
    await idleAgent(fixtures[0])
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
      const { id } = agents.send('term', 'stop me')
      agents.send('term', 'then this')
      await vi.waitFor(() => expect(typed()).toEqual(['stop me']))
      await expect(agentTerminals.interrupt('term')).resolves.toEqual({ ok: true })
      expect(terminal.writes.at(-1)?.data).toBe('\x03')
      // A prompt on its way cannot be taken back.
      expect(agents.withdraw('term', id)).toBeNull()
      await vi.advanceTimersByTimeAsync(SUBMIT_CONFIRM_MS)
      await vi.waitFor(() => expect(prompts()).toEqual(['stop me:failed', 'then this:queued']))
      expect(agents.withdraw('term', id)).toEqual({ prompt: 'stop me', attachments: [] })
      await vi.waitFor(() => expect(typed()).toEqual(['stop me', '\x03', 'then this']))
    } finally {
      vi.useRealTimers()
    }
  })

  it('an agent that exits drops its prompts, failed ones too', async () => {
    await idleAgent(fixtures[0])
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
      agents.send('term', 'lost')
      agents.send('term', 'never')
      await vi.waitFor(() => expect(typed()).toEqual(['lost']))
      await vi.advanceTimersByTimeAsync(SUBMIT_CONFIRM_MS)
      await vi.waitFor(() => expect(prompts()).toEqual(['lost:failed', 'never:queued']))
    } finally {
      vi.useRealTimers()
    }
    terminal.exit('pty-1', 0)
    expect(agents.prompts.of('term')).toEqual([])
    await expect(agentTerminals.send('term', 'too late')).resolves.toEqual({ ok: false, error: 'agent-not-running' })
  })

  it('refuses to type into an agent at work, without typing', async () => {
    const agent = await idleAgent(fixtures[0])
    await agent.start()
    await expect(agentTerminals.send('term', 'now')).resolves.toEqual({ ok: false, error: 'agent-busy' })
    expect(terminal.writes).toEqual([])
  })

  // Started by hand in its terminal: `cd elsewhere && codex`. Cate installs
  // hooks only in the checkout the terminal opened in, so an agent outside
  // it reports no turn of the prompts it takes.
  it.each(['codex', 'opencode'] as const)('%s run outside the terminal\'s checkout is never typed into', async (agentId) => {
    const elsewhere = tmp('elsewhere')
    // Hooks there would not count: Cate looks only in the checkout.
    const installed = vi.spyOn(agents.hooks, 'hooksInstalled').mockResolvedValue(true)
    vi.spyOn(agents.hooks, 'hookTrust').mockResolvedValue('trusted')
    await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.cd('pty-1', elsewhere)
    procTree.nameByPid.set(1, AGENT_DEFS[agentId].command)
    terminal.scan('pty-1', 'term', AGENT_DEFS[agentId].command)
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + AGENT_BOOT_MS)
    try {
      await vi.waitFor(() => {
        terminal.scan('pty-1', 'term', AGENT_DEFS[agentId].command)
        expect(agents.panels.state('term')).toMatchObject({ present: true, hooksOutside: true })
      })
      expect(agents.panels.state('term')?.canReceivePrompt).toBe(false)
      expect(installed).not.toHaveBeenCalled()
      agents.send('term', 'task')
      terminal.scan('pty-1', 'term', AGENT_DEFS[agentId].command)
      await new Promise((resolve) => setTimeout(resolve, 50))
      expect(terminal.writes).toEqual([])
      expect(prompts()).toEqual(['task:queued'])
    } finally { clock.mockRestore() }
  })

  it('an agent run in a folder inside the terminal\'s checkout uses the checkout\'s hooks', async () => {
    const sub = path.join(root, 'packages', 'app')
    fs.mkdirSync(sub, { recursive: true })
    const installed = vi.spyOn(agents.hooks, 'hooksInstalled').mockImplementation(async (cwd) => cwd === root)
    vi.spyOn(agents.hooks, 'hookTrust').mockResolvedValue('trusted')
    await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.cd('pty-1', sub)
    procTree.nameByPid.set(1, 'codex')
    terminal.scan('pty-1', 'term', 'codex')
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + AGENT_BOOT_MS)
    try {
      await vi.waitFor(() => {
        terminal.scan('pty-1', 'term', 'codex')
        expect(agents.panels.state('term')).toMatchObject({ status: 'waitingForInput', canReceivePrompt: true })
      })
    } finally { clock.mockRestore() }
    expect(installed).toHaveBeenCalledWith(root, 'codex')
    expect(agents.panels.state('term')).not.toHaveProperty('hooksMissing')
  })

  it('an agent back in the terminal\'s checkout after running outside it takes prompts', async () => {
    const elsewhere = tmp('elsewhere')
    vi.spyOn(agents.hooks, 'hooksInstalled').mockImplementation(async (cwd) => cwd === root)
    vi.spyOn(agents.hooks, 'hookTrust').mockResolvedValue('trusted')
    await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.cd('pty-1', elsewhere)
    procTree.nameByPid.set(1, 'codex')
    terminal.scan('pty-1', 'term', 'codex')
    let now = Date.now() + AGENT_BOOT_MS
    const clock = vi.spyOn(Date, 'now').mockImplementation(() => now)
    try {
      await vi.waitFor(() => {
        terminal.scan('pty-1', 'term', 'codex')
        expect(agents.panels.state('term')).toMatchObject({ hooksOutside: true })
      })
      terminal.cd('pty-1', root)
      now += 60_000
      await vi.waitFor(() => {
        terminal.scan('pty-1', 'term', 'codex')
        expect(agents.panels.state('term')).toMatchObject({ status: 'waitingForInput', canReceivePrompt: true })
      })
    } finally { clock.mockRestore() }
    expect(agents.panels.state('term')).not.toHaveProperty('hooksOutside')
  })
})
