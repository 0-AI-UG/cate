import { describe, expect, it, vi } from 'vitest'
import { createLogger } from '@kernel/log/contract'
import { isRpcError, RpcError } from '@kernel/rpc/contract'
import type { ApiSessionContext } from '@kernel/api/contract'
import type { Json, PanelRecord, WorkspaceDocument } from '@workspace/document/contract'
import { createDocument } from '@workspace/document/contract'
import { TERMINAL_RESTORE_LAUNCH, type SpawnParams, type TerminalStatus, type TerminalStatusChange } from '@services/terminal/contract'
import type { SessionKit } from '@panels/framework/runtime'
import type { AgentsRuntime } from '@services/agents/runtime'
import { TerminalSession, type SessionTerminalService } from './session'
import { createTerminalPanels } from './runtime'
import type { TerminalSnapshot } from './contract'

function fakeTerminal() {
  const spawns: SpawnParams[] = []
  const writes: Array<{ id: string; data: string }> = []
  const closed: string[] = []
  const killed: string[] = []
  const statuses: Record<string, TerminalStatus> = {}
  const listeners = new Set<(change: TerminalStatusChange) => void>()
  let seq = 0
  let failNext: Error | null = null
  const service: SessionTerminalService = {
    async spawn(params) {
      spawns.push(params)
      if (failNext) {
        const err = failNext
        failNext = null
        throw err
      }
      const id = `pty-${++seq}`
      statuses[id] = {
        id, panelId: params.panelId ?? null, pid: 100 + seq, shell: '/bin/zsh', alive: true, exitCode: null,
        activity: { type: 'idle' }, cwd: params.cwd ?? null, viewers: 0,
      }
      return { id, pid: 100 + seq, shell: '/bin/zsh', command: params.launch?.kind === 'command' }
    },
    write: (id, data) => { writes.push({ id, data }) },
    kill: (id) => { killed.push(id) },
    close: (id) => { closed.push(id) },
    read: async (id, lines) => ({ alt: false, text: `screen of ${id}${lines ? ` (${lines})` : ''}` }),
    statuses: () => statuses,
    refreshActivity: async () => { found?.() },
    onStatusChange(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
  }
  /** What the next fresh look at the terminals finds. */
  let found: (() => void) | null = null
  const update = (id: string, patch: Partial<TerminalStatus>) => {
    statuses[id] = { ...statuses[id], ...patch }
    for (const listener of listeners) listener({ [id]: statuses[id] })
  }
  return { service, spawns, writes, closed, killed, update, onRefresh: (apply: () => void) => { found = apply }, failOnce: (err: Error) => { failNext = err } }
}

function fakeKit(record: PanelRecord, saved?: Json, canvases = {}) {
  let doc: WorkspaceDocument = {
    ...createDocument(),
    canvases,
    panels: { [record.id]: record },
    worktrees: { wt: { id: 'wt', path: '/repo/.worktrees/wt', color: 'green', status: 'ready' as never } },
  }
  let stored = saved
  const applied: unknown[] = []
  const kit = {
    panelId: record.id,
    document: {
      get: () => doc,
      apply: (change: unknown) => {
        applied.push(change)
        const c = change as { kind: string; id: string; patch: { worktreeId?: string | null; fields?: Record<string, Json> } }
        if (c.kind === 'updatePanel') {
          const current = doc.panels[c.id]
          const fields = { ...current.fields, ...c.patch.fields }
          for (const [k, v] of Object.entries(fields)) if (v === null) delete fields[k]
          const next: PanelRecord = { ...current, fields }
          if (c.patch.worktreeId) next.worktreeId = c.patch.worktreeId
          else delete next.worktreeId
          doc = { ...doc, panels: { ...doc.panels, [c.id]: next } }
        }
        return 1
      },
    },
    store: { read: () => stored, write: (value: Json) => { stored = value }, flush: async () => {} },
    log: createLogger('test'),
    surface: async () => undefined,
    session: () => undefined,
  } as unknown as SessionKit
  return { kit, applied, stored: () => stored, doc: () => doc }
}

const record = (fields: Record<string, Json> = {}, worktreeId?: string): PanelRecord => ({
  id: 'p1', type: 'terminal', title: 'Terminal 1', fields, ...(worktreeId ? { worktreeId } : {}),
})

type MovableAgent = NonNullable<ReturnType<AgentsRuntime['movable']>>
const START = { kind: 'agents.start', params: { agentId: 'codex' } }
const agent = (ready: boolean, resumes = true): MovableAgent => ({ agentId: 'codex', agentName: 'Codex', ready, resumes })

/** The agents service with one agent in the panel, or none. */
function fakeAgents(agent: MovableAgent | null = null) {
  return { movable: vi.fn(() => agent), move: vi.fn<AgentsRuntime['move']>(() => agent?.resumes ? TERMINAL_RESTORE_LAUNCH : START) }
}

function setup(options: { fields?: Record<string, Json>; worktreeId?: string; saved?: Json; agent?: MovableAgent; canvases?: WorkspaceDocument['canvases'] } = {}) {
  const agents = fakeAgents(options.agent)
  const terminal = fakeTerminal()
  const k = fakeKit(record(options.fields, options.worktreeId), options.saved, options.canvases)
  const session = new TerminalSession(k.kit, record(options.fields, options.worktreeId), {
    terminal: terminal.service,
    root: '/repo',
    agents,
  })
  return { terminal, session, agents, ...k }
}

const snap = (session: TerminalSession): TerminalSnapshot => session.snapshot()
const ctx = { panelId: 'p1', method: 'cate.terminal.x' } as unknown as ApiSessionContext
const opCtx = { clientId: 'c1', connectionId: 1 }

describe('TerminalSession', () => {
  it.each([0, 1])('continues a command exit (%s) with a shell in the same panel and cwd', async (exitCode) => {
    const { session, terminal } = setup()
    await session.start()
    await session.launch({ kind: 'command', params: { executable: 'agent', args: ['original task'] } })
    // Busy from the start, not from the first activity scan.
    expect(session.busy()).toBe(true)
    terminal.update('pty-2', { cwd: '/repo/sub', alive: false, exitCode })
    // Repeated exit notifications must not spawn multiple shells.
    terminal.update('pty-2', { alive: false, exitCode })
    await vi.waitFor(() => expect(snap(session)).toMatchObject({ ptyId: 'pty-3', status: 'running', cwd: '/repo/sub' }))
    expect(terminal.spawns).toHaveLength(3)
    expect(terminal.spawns[2]).toMatchObject({ panelId: 'p1', cwd: '/repo/sub', continueFrom: 'pty-2' })
    expect(terminal.spawns[2].launch).toBeUndefined()
    expect(session.busy()).toBe(false)
    expect(terminal.writes).toEqual([])
    terminal.update('pty-3', { alive: false, exitCode: 0 })
    await Promise.resolve()
    expect(snap(session).status).toBe('exited')
    expect(terminal.spawns).toHaveLength(3)
  })

  it('does not open a fallback shell after the panel is removed', async () => {
    const { session, terminal } = setup()
    await session.start()
    await session.launch({ kind: 'command', params: { executable: 'agent', args: [] } })
    terminal.update('pty-2', { alive: false, exitCode: 1 })
    session.dispose('removed')
    await Promise.resolve()
    expect(terminal.spawns).toHaveLength(2)
  })

  it('shows a fallback shell failure without looping and releases the old PTY on removal', async () => {
    const { session, terminal } = setup()
    await session.start()
    await session.launch({ kind: 'command', params: { executable: 'agent', args: [] } })
    terminal.failOnce(new Error('shell unavailable'))
    terminal.update('pty-2', { alive: false, exitCode: 1 })
    await vi.waitFor(() => expect(snap(session)).toMatchObject({ status: 'failed', error: 'shell unavailable', ptyId: 'pty-2' }))
    expect(terminal.spawns).toHaveLength(3)
    session.dispose('removed')
    expect(terminal.closed).toContain('pty-2')
  })

  it('has no side effects until start, then spawns in its checkout', async () => {
    const { session, terminal } = setup({ worktreeId: 'wt' })
    expect(terminal.spawns).toEqual([])
    await session.start()
    expect(terminal.spawns).toHaveLength(1)
    expect(terminal.spawns[0]).toMatchObject({ cwd: '/repo/.worktrees/wt', panelId: 'p1', restore: true })
    expect(terminal.spawns[0].launch).toEqual(TERMINAL_RESTORE_LAUNCH)
    expect(snap(session)).toMatchObject({ ptyId: 'pty-1', status: 'running', title: 'zsh', cwd: '/repo/.worktrees/wt' })
  })

  it('starts at the size of its canvas panel, and in a dock at one the view then changes', async () => {
    const dock = { kind: 'stack', id: 's', panels: ['p1'], activeId: 'p1' }
    const node = { id: 'n', rect: { origin: { x: 0, y: 0 }, size: { width: 722, height: 448 } }, dock }
    const onCanvas = setup({ canvases: { c: { id: 'c', nodes: { n: node } } } as unknown as WorkspaceDocument['canvases'] })
    await onCanvas.session.start()
    expect(onCanvas.terminal.spawns[0]).toMatchObject({ cols: 100, rows: 30 })
    const docked = setup()
    await docked.session.start()
    expect(docked.terminal.spawns[0]).toMatchObject({ cols: 80, rows: 24 })
  })

  it('starts in the background of a runtime start: shown as starting, and removable meanwhile', async () => {
    const { session, terminal } = setup()
    expect(session.startsInBackground).toBe(true)
    const started = session.start()
    expect(snap(session)).toMatchObject({ status: 'starting', ptyId: null })
    expect(session.closeBlocker()).toBeNull()
    session.dispose('removed')
    await started
    // The PTY that came up after the removal goes too.
    expect(terminal.closed).toEqual(terminal.spawns.map((_, i) => `pty-${i + 1}`))
  })

  it('falls back to the record cwd, then the root', async () => {
    const a = setup({ fields: { cwd: '/repo/sub' } })
    await a.session.start()
    expect(a.terminal.spawns[0].cwd).toBe('/repo/sub')
    const b = setup()
    await b.session.start()
    expect(b.terminal.spawns[0].cwd).toBe('/repo')
  })

  it('publishes a failed spawn and restarts on request', async () => {
    const { session, terminal } = setup()
    terminal.failOnce(new RpcError('untrusted', 'workspace is not trusted'))
    await session.start()
    expect(snap(session)).toMatchObject({ status: 'failed', error: 'workspace is not trusted', ptyId: null })
    await session.handleOp({ kind: 'restart' }, opCtx)
    expect(snap(session)).toMatchObject({ status: 'running', ptyId: 'pty-1', error: null })
  })

  it('follows the PTY status: activity, title, cwd and exit', async () => {
    const { session, terminal } = setup()
    await session.start()
    terminal.update('pty-1', { activity: { type: 'running', processName: 'vim' }, cwd: '/repo/src' })
    expect(snap(session)).toMatchObject({ title: 'vim', cwd: '/repo/src', activity: { type: 'running', processName: 'vim' } })
    terminal.update('pty-1', { alive: false, exitCode: 3, activity: { type: 'idle' } })
    expect(snap(session)).toMatchObject({ status: 'exited', exitCode: 3, title: 'zsh' })
  })

  it('refuses to close with dirty while a program runs, unless discarded', async () => {
    const { session, terminal } = setup()
    await session.start()
    expect(session.closeBlocker()).toBeNull()
    terminal.update('pty-1', { activity: { type: 'running', processName: 'npm' } })
    const error = session.closeBlocker()
    expect(isRpcError(error, 'dirty')).toBe(true)
    expect(error!.data).toEqual({ processName: 'npm' })
    await expect(session.handleOp({ kind: 'restart' }, opCtx)).rejects.toMatchObject({ code: 'dirty' })
  })

  it('looks at the terminal afresh before it lets a program go: the last scan may predate it', async () => {
    for (const op of [{ kind: 'prepareClose' }, { kind: 'restart' }, { kind: 'switchWorktree', worktreeId: 'wt' }]) {
      const { session, terminal } = setup()
      await session.start()
      terminal.onRefresh(() => terminal.update('pty-1', { activity: { type: 'running', processName: 'vite' } }))
      await expect(session.handleOp(op, opCtx), op.kind).rejects.toMatchObject({ code: 'dirty', data: { processName: 'vite' } })
      expect(terminal.closed).toEqual([])
    }
  })

  it('closes its PTY when removed but not on shutdown', async () => {
    const a = setup()
    await a.session.start()
    a.session.dispose('removed')
    expect(a.terminal.closed).toEqual(['pty-1'])
    const b = setup()
    await b.session.start()
    b.session.dispose('shutdown')
    expect(b.terminal.closed).toEqual([])
  })

  it('serves cate.terminal read, type and press', async () => {
    const { session, terminal } = setup()
    await session.start()
    await expect(session.handleApi!('read', { lines: 5 }, ctx)).resolves.toEqual({ panelId: 'p1', alt: false, text: 'screen of pty-1 (5)' })
    await session.handleApi!('type', { text: 'ls -la' }, ctx)
    await session.handleApi!('press', { keys: 'ctrl-c Enter' }, ctx)
    expect(terminal.writes).toEqual([{ id: 'pty-1', data: 'ls -la' }, { id: 'pty-1', data: '\x03\r' }])
    await expect(session.handleApi!('press', { keys: 'hyper' }, ctx)).rejects.toMatchObject({ code: 'rejected' })
  })

  it('gives the end of its screen as context, and nothing before it has a terminal', async () => {
    const { session } = setup()
    expect(await session.flowContent()).toBeNull()
    await session.start()
    expect(await session.flowContent()).toEqual({
      shows: 'the end of its screen', text: 'screen of pty-1 (40)', keep: 'end', rest: 'cate terminal read --panel p1',
    })
  })

  it('reads an exited terminal but refuses input to it', async () => {
    const { session, terminal } = setup()
    await session.start()
    terminal.update('pty-1', { alive: false, exitCode: 0 })
    await expect(session.handleApi!('read', {}, ctx)).resolves.toMatchObject({ text: 'screen of pty-1' })
    await expect(session.handleApi!('type', { text: 'x' }, ctx)).rejects.toMatchObject({ code: 'rejected' })
  })

  it('restores with the terminal service\'s restore launch', async () => {
    const first = setup()
    await first.session.start()
    expect(first.stored()).toEqual({ cwd: '/repo' })

    const second = setup({ saved: first.stored() })
    await second.session.start()
    expect(second.terminal.spawns[0]).toMatchObject({ cwd: '/repo', restore: true, launch: TERMINAL_RESTORE_LAUNCH })
  })

  it('restores in its last cwd and falls back to the checkout when it is gone', async () => {
    const { session, terminal } = setup({ saved: { cwd: '/repo/gone' } })
    terminal.failOnce(new Error('ENOENT'))
    await session.start()
    expect(terminal.spawns.map((s) => s.cwd)).toEqual(['/repo/gone', '/repo'])
    expect(snap(session)).toMatchObject({ status: 'running', cwd: '/repo' })
  })

  it('switches worktree: records it and spawns a fresh shell there', async () => {
    const { session, terminal, agents, applied, stored } = setup()
    await session.start()
    await session.handleOp({ kind: 'switchWorktree', worktreeId: 'wt' }, opCtx)
    expect(applied).toEqual([{ kind: 'updatePanel', id: 'p1', patch: { worktreeId: 'wt', fields: { cwd: '/repo/.worktrees/wt' } } }])
    expect(terminal.closed).toEqual(['pty-1'])
    expect(terminal.spawns[1]).toMatchObject({ cwd: '/repo/.worktrees/wt' })
    expect(terminal.spawns[1].restore).toBeUndefined()
    expect(terminal.spawns[1].launch).toBeUndefined()
    expect(agents.move).not.toHaveBeenCalled()
    expect(snap(session).ptyId).toBe('pty-2')
    expect(stored()).toEqual({ cwd: '/repo/.worktrees/wt' })
    await expect(session.handleOp({ kind: 'switchWorktree', worktreeId: 'missing' }, opCtx)).rejects.toMatchObject({ code: 'gone' })
  })

  it('switches worktree with an agent at its prompt without asking, and resumes its session there', async () => {
    const { session, terminal, agents, doc } = setup({ agent: agent(true) })
    await session.start()
    terminal.update('pty-1', { activity: { type: 'running', processName: 'claude' } })
    // Bound first: the session moves to the panel's new checkout, before its
    // old process is closed.
    agents.move.mockImplementation(() => {
      expect(doc().panels.p1.worktreeId).toBe('wt')
      expect(terminal.closed).toEqual([])
      return TERMINAL_RESTORE_LAUNCH
    })
    await session.handleOp({ kind: 'switchWorktree', worktreeId: 'wt' }, opCtx)
    expect(agents.move.mock.calls).toEqual([['p1', agent(true), { from: '/repo', to: '/repo/.worktrees/wt' }]])
    expect(terminal.closed).toEqual(['pty-1'])
    expect(terminal.spawns[1]).toMatchObject({ cwd: '/repo/.worktrees/wt', launch: TERMINAL_RESTORE_LAUNCH })
    // The old checkout's screen is not restored.
    expect(terminal.spawns[1].restore).toBeUndefined()
  })

  it('names both checkouts when an agent moves back to the root', async () => {
    const { session, agents } = setup({ worktreeId: 'wt', agent: agent(true) })
    await session.start()
    await session.handleOp({ kind: 'switchWorktree', worktreeId: null }, opCtx)
    expect(agents.move.mock.calls).toEqual([['p1', agent(true), { from: '/repo/.worktrees/wt', to: '/repo' }]])
  })

  it('asks before it interrupts a working agent, then resumes its session', async () => {
    const { session, terminal, agents, applied } = setup({ agent: agent(false) })
    await session.start()
    await expect(session.handleOp({ kind: 'switchWorktree', worktreeId: 'wt' }, opCtx)).rejects.toMatchObject({
      code: 'dirty', message: 'Codex is working in Terminal 1', data: { resumes: true },
    })
    expect(applied).toEqual([])
    expect(agents.move).not.toHaveBeenCalled()
    expect(terminal.closed).toEqual([])
    await session.handleOp({ kind: 'switchWorktree', worktreeId: 'wt', discard: true }, opCtx)
    expect(agents.move).toHaveBeenCalledOnce()
    expect(terminal.spawns[1]).toMatchObject({ launch: TERMINAL_RESTORE_LAUNCH })
  })

  it('starts an agent without a conversation anew in the other worktree', async () => {
    const { session, terminal } = setup({ agent: agent(true, false) })
    await session.start()
    terminal.update('pty-1', { activity: { type: 'running', processName: 'codex' } })
    await session.handleOp({ kind: 'switchWorktree', worktreeId: 'wt' }, opCtx)
    expect(terminal.spawns[1]).toMatchObject({ cwd: '/repo/.worktrees/wt', launch: START })
  })

  it('asks before it stops an agent whose conversation Cate does not know, and promises no more', async () => {
    const { session, terminal } = setup({ agent: agent(false, false) })
    await session.start()
    terminal.update('pty-1', { activity: { type: 'running', processName: 'codex' } })
    const refused = session.handleOp({ kind: 'switchWorktree', worktreeId: 'wt' }, opCtx)
    await expect(refused).rejects.toMatchObject({ code: 'dirty', data: { processName: 'codex' } })
    await expect(refused).rejects.not.toHaveProperty('data.resumes')
    await session.handleOp({ kind: 'switchWorktree', worktreeId: 'wt', discard: true }, opCtx)
    expect(terminal.spawns[1]).toMatchObject({ launch: START })
  })

  it('looks for the agent after the fresh look at the terminal', async () => {
    const { session, terminal, agents } = setup()
    await session.start()
    let looked = false
    terminal.onRefresh(() => { looked = true })
    agents.movable.mockImplementation(() => { expect(looked).toBe(true); return null })
    await session.handleOp({ kind: 'switchWorktree', worktreeId: 'wt' }, opCtx)
    expect(agents.movable).toHaveBeenCalled()
  })

  it('switches to a plain shell when a program that cannot move is discarded', async () => {
    const { session, terminal, agents } = setup()
    await session.start()
    terminal.update('pty-1', { activity: { type: 'running', processName: 'opencode' } })
    const refused = session.handleOp({ kind: 'switchWorktree', worktreeId: 'wt' }, opCtx)
    await expect(refused).rejects.toMatchObject({ code: 'dirty', data: { processName: 'opencode' } })
    await expect(refused).rejects.not.toHaveProperty('data.resumes')
    await session.handleOp({ kind: 'switchWorktree', worktreeId: 'wt', discard: true }, opCtx)
    expect(terminal.spawns[1].launch).toBeUndefined()
    expect(agents.move).not.toHaveBeenCalled()
  })

  it('terminates and rejects unknown ops', async () => {
    const { session, terminal } = setup()
    await session.start()
    await session.handleOp({ kind: 'terminate' }, opCtx)
    expect(terminal.killed).toEqual(['pty-1'])
    await expect(session.handleOp({ kind: 'nope' }, opCtx)).rejects.toMatchObject({ code: 'rejected' })
  })

  it('closes a PTY whose spawn finished after dispose', async () => {
    const { session, terminal } = setup()
    const spawn = terminal.service.spawn
    let release!: () => void
    const gate = new Promise<void>((resolve) => { release = resolve })
    terminal.service.spawn = async (params) => { const result = await spawn(params); await gate; return result }
    const started = session.start()
    await vi.waitFor(() => expect(terminal.spawns).toHaveLength(1))
    session.dispose('removed')
    release()
    await started
    expect(terminal.closed).toEqual(['pty-1'])
    expect(snap(session).ptyId).toBeNull()
  })
})

describe('createTerminalPanels', () => {
  it('acknowledges placement while session startup is still pending', async () => {
    const terminal = fakeTerminal()
    const panels = createTerminalPanels({ terminal: terminal.service, root: '/repo', agents: fakeAgents() })
    const kit = {
      newId: () => 'p1',
      record: () => record(),
      add: () => 'p1',
      uniqueTitle: (title: string) => title,
    }
    let finish!: () => void
    const started = new Promise<void>((resolve) => { finish = resolve })
    const terminals = panels.agentTerminals(kit as never, { started: () => started })
    await expect(terminals.create({ cwd: '/repo', title: 'Agent', launch: { kind: 'agents.start', params: { agentId: 'codex' } }, placement: {} })).resolves.toBe('p1')
    expect(terminals.state('p1')).toMatchObject({ alive: false, starting: true })
    expect(terminal.spawns).toHaveLength(0)
    finish()
    await started
  })

  it('hands a pending launch to the first spawn only', async () => {
    const terminal = fakeTerminal()
    const panels = createTerminalPanels({ terminal: terminal.service, root: '/repo', agents: fakeAgents() })
    const k = fakeKit(record())
    let added: PanelRecord | null = null
    let placed: unknown
    const kit = {
      newId: () => 'p1',
      record: (_type: string, init: { id: string; title?: string; fields?: Record<string, Json> }) =>
        ({ id: init.id, type: 'terminal', title: init.title ?? 'Terminal', fields: init.fields ?? {} }) as PanelRecord,
      add: (r: PanelRecord, placement: unknown) => { added = r; placed = placement; return r.id },
      uniqueTitle: (title: string) => title,
    }
    const sessions = new Map<string, TerminalSession>()
    const terminals = panels.agentTerminals(kit as never, {
      started: async (panelId) => {
        const session = new panels.session(k.kit, added!) as unknown as TerminalSession
        sessions.set(panelId, session)
        await session.start()
      },
    })
    const launch = { kind: 'agents.start', params: { agentId: 'codex', prompt: 'go' } }
    await expect(terminals.create({ cwd: '/repo', title: 'Agent', launch, placement: { near: 'canvas' } })).resolves.toBe('p1')
    await vi.waitFor(() => expect(terminals.state('p1')).toEqual({ alive: true, busy: false }))
    expect(placed).toEqual({ near: 'canvas' })
    expect(terminal.spawns[0]).toMatchObject({ launch, cwd: '/repo' })
    expect(terminal.spawns[0].restore).toBeUndefined()
    expect(terminals.state('p1')).toEqual({ alive: true, busy: false })
    expect(terminals.state('nope')).toBeNull()
    await sessions.get('p1')!.handleOp({ kind: 'restart' }, opCtx)
    expect(terminal.spawns[1].launch).toBeUndefined()
  })
})
