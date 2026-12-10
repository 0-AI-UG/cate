import fs, { mkdtempSync, rmSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { panelDefinition } from '@panels/definitions'
import { createTerminalService, type ActivityScan, type EnvContributor, type LaunchResolver, type PtyProcess, type PtySpawner, type SpawnInfo } from '@services/terminal/runtime'
import { createLogger } from '@kernel/log/contract'
import type { PanelRecord, PanelRelation } from '@workspace/document/contract'
import { TERMINAL_RESTORE_LAUNCH } from '@services/terminal/contract'
import { AGENT_DEFS, AGENT_LAUNCH, ATTACHMENTS_ONLY_PROMPT, agentLaunchCommand, agentPhase, type AgentConversation, type AgentId, type AgentStep } from '../contract'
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
    cwd: async () => '/fallback-cwd',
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
    async spawn(info: Partial<SpawnInfo> & { terminalId: string; panelId: string; cwd: string }): Promise<Record<string, string>> {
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
          tree: procTree,
        })
      }
    },
    exit(terminalId: string, code: number): void {
      for (const o of exits) o(terminalId, code)
    },
  }
}

function fakeDocument(panels: PanelRecord[], relations: PanelRelation[] = []) {
  const modes = new Map<string, RelationContextMode>()
  const titles: Array<{ panelId: string; title: string }> = []
  const document: AgentsDocument = {
    panel: (id) => panels.find((panel) => panel.id === id),
    panels: () => panels,
    relations: () => relations,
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
let root: string
let stampsFile: string
let hookConfig: Partial<Record<AgentId, 'auto' | 'on' | 'off'>>

async function post(env: Record<string, string>, agentId: string, payload: Record<string, unknown>, pid?: number): Promise<string> {
  const response = await fetch(`${env.CATE_HOOK_ENDPOINT}/hook`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', authorization: `Bearer ${env.CATE_HOOK_TOKEN}` },
    body: JSON.stringify({ agentId, terminalId: env.CATE_TERMINAL_ID, pid, payload }),
  })
  return response.text()
}

beforeEach(() => {
  notifications = []
  procTree = { nameByPid: new Map(), childrenByPid: new Map() }
  hookConfig = {}
  root = tmp('root')
  stampsFile = path.join(tmp('agents-stamps'), 'stamps.json')
  terminal = fakeTerminal()
  doc = fakeDocument([
    { id: 'term', type: 'terminal', title: 'Terminal', fields: {} },
    { id: 'browser', type: 'browser', title: 'Browser', fields: {} },
  ], [{ id: 'r', fromPanelId: 'term', toPanelId: 'browser' }])
  agents = createAgentsCore({
    root,
    agentsDir: tmp('agents'),
    trust: { isTrusted: () => true, requireTrusted: () => {} },
    settings: { agentHookInjection: () => hookConfig, panelRelationsEnabled: () => true },
    relationRole: (type) => panelDefinition(type)?.relation,
    hostsAgent: (type) => panelDefinition(type)?.hostsAgent === true,
    document: doc.document,
    resolveCheckout: async (cwd) => cwd ?? root,
    snapshot: async () => procTree,
    notify: (event) => { notifications.push(event) },
    homeDir: tmp('home'),
    hookOptions: {
      titleRetryDelaysMs: [0],
      sessionStores: { ...AGENT_SESSION_STORES, 'claude-code': { ...AGENT_SESSION_STORES['claude-code'], title: async () => 'Fix login bug', conversation: async () => [{ role: 'user', text: 'hi' }] } },
    },
  }, (base) => agentTerminals = createTerminalAgents(base, terminal.service, { stampsFile }))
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

  it('a just opened agent is ready before its first hook, unless its hooks need approval', async () => {
    vi.spyOn(agents.hooks, 'hooksInstalled').mockResolvedValue(true)
    const trust = vi.spyOn(agents.hooks, 'hookTrust').mockResolvedValue('trusted')
    await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    procTree.nameByPid.set(1, 'codex')
    terminal.scan('pty-1', 'term', 'codex')
    expect(agentPhase(agents.panels.state('term') ?? undefined)).toBe('attention')
    // Showing ready does not open prompt delivery: only a hook proves it.
    expect(agents.panels.state('term')?.canReceivePrompt).toBe(false)

    trust.mockResolvedValue('approval-required')
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 16_000)
    try {
      terminal.scan('pty-1', 'term', 'codex')
      await vi.waitFor(() => expect(agentPhase(agents.panels.state('term') ?? undefined)).toBe('unknown'))
    } finally { clock.mockRestore() }
  })

  it('an agent launched with a prompt works from launch, before its first hook', async () => {
    const launch = { kind: AGENT_LAUNCH.start, params: { agentId: 'opencode', prompt: 'Fix it' } }
    await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root, launch })
    procTree.nameByPid.set(1, 'opencode')
    terminal.scan('pty-1', 'term', 'opencode')
    expect(agents.panels.state('term')).toMatchObject({ status: 'running', canReceivePrompt: false })
    expect(agentPhase(agents.panels.state('term') ?? undefined)).toBe('running')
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
    expect(notifications).toEqual([{ kind: 'agent.needsInput', panelId: 'term', title: 'Claude Code needs input', body: 'Claude Code is waiting for your response.' }])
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
    agentTerminals = createTerminalAgents(agents, terminal.service, { stampsFile })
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
    agentTerminals = createTerminalAgents(agents, terminal.service, { stampsFile })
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
    await post(env, 'codex', { hook_event_name: 'SessionStart', session_id: 'saved-session', cwd: root })
    expect(agentTerminals.state('term')).toMatchObject({ status: 'waitingForInput', canReceivePrompt: true })
    expect(agentTerminals.state('term')?.resumeObserved).toBeUndefined()
    // The next turn is hook-driven; rediscovery cannot turn it idle again.
    await post(env, 'codex', { hook_event_name: 'UserPromptSubmit', session_id: 'saved-session', cwd: root })
    terminal.scan('restored-pty', 'term', 'codex')
    expect(agentTerminals.state('term')).toMatchObject({ status: 'running', canReceivePrompt: false })
    identify.mockRestore()
  })

  it.each(['different-session', 'changed-checkout'])('does not show the resume hint when identity does not match: %s', async (mismatch) => {
    const first = await terminal.spawn({ terminalId: 'old-pty', panelId: 'term', cwd: root })
    await post(first, 'codex', { hook_event_name: 'SessionStart', session_id: 'saved-session', cwd: root })
    agentTerminals.dispose()
    agentTerminals = createTerminalAgents(agents, terminal.service, { stampsFile })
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

  it('resolves a start launch to the canonical argv', async () => {
    expect(await terminal.intents.get(AGENT_LAUNCH.start)!({ agentId: 'opencode', prompt: 'Fix it' }, { cwd: root, panelId: 'w' }))
      .toEqual({ command: { executable: 'opencode', args: ['--prompt', 'Complete this coding task:\n\nFix it'] } })
    expect(() => terminal.intents.get(AGENT_LAUNCH.start)!({ agentId: '/bin/sh', prompt: 'x' }, { cwd: root, panelId: 'w' })).toThrow()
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

  it.each(['claude-code', 'cursor'] as const)('%s gives attachments to the submit hook, never typing their paths', async (agentId) => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', AGENT_DEFS[agentId].command)
    await post(env, agentId, { hook_event_name: agentId === 'cursor' ? 'sessionStart' : 'SessionStart', session_id: 'sess-1', cwd: root })
    const sent = agentTerminals.send('term', '', ['/data/photo.jpg'])
    await vi.waitFor(() => expect(terminal.writes).toHaveLength(2))
    expect(terminal.writes[0].data).toBe(`\x1b[200~${ATTACHMENTS_ONLY_PROMPT}\x1b[201~`)
    const output = JSON.parse(await post(env, agentId, { hook_event_name: agentId === 'cursor' ? 'beforeSubmitPrompt' : 'UserPromptSubmit', session_id: 'sess-1', cwd: root }))
    const context = agentId === 'cursor' ? output.additional_context : output.hookSpecificOutput.additionalContext
    expect(context).toContain('Browser')
    expect(context).toContain('- /data/photo.jpg')
    await expect(sent).resolves.toEqual({ ok: true })
    // The turn took them: the next prompt goes without.
    await post(env, agentId, { hook_event_name: agentId === 'cursor' ? 'stop' : 'Stop', session_id: 'sess-1', cwd: root })
    const next = await post(env, agentId, { hook_event_name: agentId === 'cursor' ? 'beforeSubmitPrompt' : 'UserPromptSubmit', session_id: 'sess-1', cwd: root })
    expect(next).not.toContain('photo.jpg')
  })

  it('types attachment paths after the prompt for an agent without a submit hook', async () => {
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    terminal.scan('pty-1', 'term', 'grok')
    await post(env, 'grok', { hookEventName: 'session_start', sessionId: 'sess-1', cwd: root })
    const sent = agentTerminals.send('term', 'what is this', ['/data/photo.jpg'])
    await vi.waitFor(() => expect(terminal.writes).toHaveLength(2))
    expect(terminal.writes[0].data).toBe('\x1b[200~what is this\r\r/data/photo.jpg\x1b[201~')
    await post(env, 'grok', { hookEventName: 'user_prompt_submit', sessionId: 'sess-1', cwd: root })
    await expect(sent).resolves.toEqual({ ok: true })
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

  it('starts an agent with attachments: its first turn takes them through the hook', async () => {
    const launch = { kind: AGENT_LAUNCH.start, params: { agentId: 'claude-code', prompt: '', attachments: ['/data/photo.jpg'] } }
    expect(await terminal.intents.get(AGENT_LAUNCH.start)!(launch.params, { cwd: root, panelId: 'term' }))
      .toEqual({ command: agentLaunchCommand({ agentId: 'claude-code', prompt: ATTACHMENTS_ONLY_PROMPT }) })
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root, launch })
    const output = JSON.parse(await post(env, 'claude-code', { hook_event_name: 'UserPromptSubmit', session_id: 'sess-1', cwd: root }))
    expect(output.hookSpecificOutput.additionalContext).toContain('- /data/photo.jpg')
    // Without a submit hook the paths are in the launch prompt.
    expect(await terminal.intents.get(AGENT_LAUNCH.start)!({ agentId: 'grok', prompt: 'what is this', attachments: ['/data/photo.jpg'] }, { cwd: root, panelId: 'w' }))
      .toEqual({ command: agentLaunchCommand({ agentId: 'grok', prompt: 'what is this\n\n/data/photo.jpg' }) })
    expect(() => terminal.intents.get(AGENT_LAUNCH.start)!({ agentId: 'grok', prompt: 'x', attachments: ['relative.jpg'] }, { cwd: root, panelId: 'w' })).toThrow()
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
    hookConfig = { 'claude-code': 'on' }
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
        return post(env, agentId, { hook_event_name: agentId === 'cursor' ? 'beforeSubmitPrompt' : 'UserPromptSubmit', session_id: sessionId, cwd: root })
      }
      expect(await submit('a')).toContain('Browser')
      expect(doc.modes.size).toBe(0)
      expect(agents.promptContext.peek('term')).toBeNull()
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
    expect(agents.promptContext.peek('term')).toContain('Browser')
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

/** Native hook payloads for a turn start, file edit, and shell completion. */
const TOOL_POSTS: Record<AgentId, {
  start: Record<string, unknown>
  edit: (file: string) => Record<string, unknown>
  shell: (command: string) => Record<string, unknown>
}> = {
  'claude-code': {
    start: { hook_event_name: 'UserPromptSubmit', session_id: 's' },
    edit: (file) => ({ hook_event_name: 'PostToolUse', session_id: 's', tool_use_id: 'e', tool_name: 'Edit', tool_input: { file_path: file, old_string: 'before', new_string: 'after' }, tool_response: {} }),
    shell: (command) => ({ hook_event_name: 'PostToolUse', session_id: 's', tool_use_id: 'b', tool_name: 'Bash', tool_input: { command, description: 'Run it' }, tool_response: { stdout: '', stderr: '' } }),
  },
  codex: {
    start: { hook_event_name: 'UserPromptSubmit', session_id: 's', turn_id: 't' },
    edit: (file) => ({ hook_event_name: 'PostToolUse', session_id: 's', turn_id: 't', tool_use_id: 'e', tool_name: 'apply_patch', tool_input: { command: `*** Begin Patch\n*** Update File: ${file}\n@@\n-before\n+after\n*** End Patch` }, tool_response: 'Success.' }),
    shell: (command) => ({ hook_event_name: 'PostToolUse', session_id: 's', turn_id: 't', tool_use_id: 'b', tool_name: 'Bash', tool_input: { command }, tool_response: '' }),
  },
  cursor: {
    start: { hook_event_name: 'beforeSubmitPrompt', conversation_id: 's' },
    edit: (file) => ({ hook_event_name: 'afterFileEdit', conversation_id: 's', file_path: file, edits: [{ old_string: 'before', new_string: 'after' }] }),
    shell: (command) => ({ hook_event_name: 'postToolUse', conversation_id: 's', tool_use_id: 'b', tool_name: 'Shell', tool_input: { command }, tool_output: '{"exitCode":0}' }),
  },
  grok: {
    start: { hookEventName: 'user_prompt_submit', sessionId: 's' },
    edit: (file) => ({ hookEventName: 'post_tool_use', sessionId: 's', toolUseId: 'e', toolName: 'search_replace', toolInput: { file_path: file, old_string: 'before', new_string: 'after' }, toolResponse: {} }),
    shell: (command) => ({ hookEventName: 'post_tool_use', sessionId: 's', toolUseId: 'b', toolName: 'run_terminal_command', toolInput: { command, description: 'Run it' }, toolResponse: {} }),
  },
  kiro: {
    start: { hook_event_name: 'UserPromptSubmit', session_id: 's' },
    edit: (file) => ({ hook_event_name: 'PostToolUse', session_id: 's', tool_use_id: 'e', tool_name: 'str_replace', tool_input: { path: file, oldStr: 'before', newStr: 'after' }, tool_response: {} }),
    shell: (command) => ({ hook_event_name: 'PostToolUse', session_id: 's', tool_use_id: 'b', tool_name: 'execute_bash', tool_input: { command }, tool_response: {} }),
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

  it('a call the CLI says failed is still a step, but never a recorded edit', async () => {
    const steps: AgentStep[] = []
    agentTerminals.onStep((_panelId, step) => steps.push(step))
    const env = await terminal.spawn({ terminalId: 'pty-1', panelId: 'term', cwd: root })
    const file = path.join(fs.realpathSync(root), 'failed.txt')
    // Each CLI's own failure spelling, where it has one.
    await post(env, 'claude-code', { ...TOOL_POSTS['claude-code'].edit(file), hook_event_name: 'PostToolUseFailure', error: 'denied by the file system' })
    await post(env, 'kiro', { ...TOOL_POSTS.kiro.edit(file), tool_response: { is_error: true } })
    expect(steps.map((step) => step.subject)).toEqual(['failed.txt', 'failed.txt'])
    await expect(agents.changes(root)).resolves.toMatchObject({ records: [] })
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
    settings: { getAll: () => ({ defaultShellPath: '', terminalScrollback: 100 }), subscribe: () => () => {} },
    log: createLogger('test'),
    env: () => ({ PATH: '/usr/bin' }),
    spawnPty,
    resolveShell: () => ({ path: '/bin/sh', args: [] }),
    signalGroup: () => {},
  })

  it('forgets a terminal that was closed', async () => {
    const terminals = service(latePty())
    agentTerminals.dispose()
    agentTerminals = createTerminalAgents(agents, terminals, { stampsFile })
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
    agentTerminals = createTerminalAgents(agents, terminals, { stampsFile })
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
    { agentId: 'grok', start: { hookEventName: 'user_prompt_submit' }, wait: { hookEventName: 'notification', notificationType: 'permission_prompt' } },
    { agentId: 'opencode', start: { type: 'session.status', status: { type: 'busy' } }, wait: { type: 'permission.asked' } },
    { agentId: 'pi', start: { type: 'before_agent_start' }, wait: { type: 'ui_prompt_start', title: 'Allow command?' } },
    // These CLIs have no permission-wait hook. Input must preserve their running state.
    { agentId: 'cursor', start: { hook_event_name: 'beforeSubmitPrompt' }, wait: null },
    { agentId: 'kiro', start: { hook_event_name: 'UserPromptSubmit' }, wait: null },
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
    if (wait) {
      await send(agentId, wait)
      // Codex and Claude PermissionRequest is a check (an automatic reviewer
      // may answer it), so the turn keeps running.
      expect(status()).toBe(agentId === 'codex' || agentId === 'claude-code' ? 'running' : 'waitingForInput')
    }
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

  it('recovers a Kiro Ctrl-C interrupt from PTY input', async () => {
    const send = await setup()
    await send('kiro', { hook_event_name: 'UserPromptSubmit' })
    expect(status()).toBe('running')
    terminal.service.write('pty-1', '\x03')
    expect(status()).toBe('waitingForInput')
    expect(notifications).toEqual([]) // a recovered interrupt is silent
  })
  it('interrupts with the CLI\'s own keys, which end a Kiro turn the same way', async () => {
    const send = await setup()
    await expect(agentTerminals.interrupt('term')).resolves.toEqual({ ok: false, error: 'agent-not-running' })
    await send('kiro', { hook_event_name: 'UserPromptSubmit' })
    await expect(agentTerminals.interrupt('term')).resolves.toEqual({ ok: true })
    expect(terminal.writes.at(-1)).toEqual({ id: 'pty-1', data: '\x03' })
    expect(status()).toBe('waitingForInput')
  })

  it('presses opencode\'s Esc twice, the second confirming the first', async () => {
    const send = await setup()
    await send('opencode', { type: 'session.status', status: { type: 'busy' } })
    const before = terminal.writes.length
    await expect(agentTerminals.interrupt('term')).resolves.toEqual({ ok: true })
    expect(terminal.writes.slice(before)).toEqual([{ id: 'pty-1', data: '\x1b' }, { id: 'pty-1', data: '\x1b' }])
  })
})
