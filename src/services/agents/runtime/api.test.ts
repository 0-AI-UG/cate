import { mkdtempSync, rmSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { isRpcError } from '@kernel/rpc/contract'
import type { ApiHandlerContext } from '@kernel/api/contract'
import type { PanelRecord } from '@workspace/document/contract'
import type { PanelAgentState } from '../contract'
import { createAgentApiHandlers } from './api'
import { agentsCapabilityImpl } from './capability'
import { createAgentsCore, type AgentsCore, type AgentTerminals } from './core'
import { AGENT_WAIT_SETTLE_MS } from './settle'
import type { AgentStarter } from './start'


function fakeTerminals() {
  const states = new Map<string, PanelAgentState>()
  const listeners = new Set<(panelId: string) => void>()
  const terminals: AgentTerminals = {
    state: (panelId) => states.get(panelId) ?? null,
    panelIds: () => states.keys(),
    send: vi.fn(async () => ({ ok: true as const })),
    interrupt: vi.fn(async () => ({ ok: true as const })),
    ask: () => null, answer: async () => ({ ok: true as const }), interruptible: (panelId) => states.get(panelId)?.status === 'running' ? 'turn' : null,
    conversation: vi.fn(async (panelId: string) => {
      const session = states.get(panelId)?.session
      return session ? { session, messages: [{ role: 'user' as const, text: 'hello' }] } : null
    }),
    conversationStamp: async () => null, subagents: async () => [], image: async () => null,
    onStep: () => () => {},
    onConversationReset: () => () => {},
    notePromptsPending: () => {},
    dispose: () => {},
    onChange: (listener) => { listeners.add(listener); return () => { listeners.delete(listener) } },
  }
  const set = (panelId: string, state: Partial<PanelAgentState>) => {
    states.set(panelId, {
      panelId, agentId: 'codex', agentName: 'Codex', label: 'Codex', status: 'waitingForInput',
      present: true, canReceivePrompt: true, session: null, ...state,
    })
    for (const listener of listeners) listener(panelId)
  }
  return { terminals, set }
}

const ctx = (overrides: Partial<ApiHandlerContext['caller']> = {}, signal = new AbortController().signal): ApiHandlerContext => ({
  caller: { kind: 'cli', id: 'caller', panelId: 'supervisor', ...overrides },
  method: 'cate.agent.x',
  signal,
  sticky: { get: () => undefined, set: () => {}, clear: () => {} },
})

const panels: PanelRecord[] = [
  { id: 'term', type: 'terminal', title: 'Backend', fields: {} },
  { id: 'term-2', type: 'terminal', title: 'Frontend', fields: {} },
]

let dir: string
let agents: AgentsCore
let terminal: ReturnType<typeof fakeTerminals>
let handlers: ReturnType<typeof createAgentApiHandlers>
let starter: AgentStarter

beforeEach(() => {
  dir = mkdtempSync(path.join(os.tmpdir(), 'cate-agents-api-'))
  terminal = fakeTerminals()
  agents = createAgentsCore({
    root: '/repo',
    agentsDir: dir,
    trust: { isTrusted: () => true, requireTrusted: () => {} },
    settings: { agentHookInjection: () => ({}) },
    panelContent: async () => null, skills: { automatic: () => [], mark: () => '', reference: async () => ({ description: '', path: null }) }, relationRole: () => undefined,
    readableFile: async (file) => typeof file === 'string' ? file : file.name,
    hostsAgent: () => false,
    document: {
      panel: (id) => panels.find((panel) => panel.id === id),
      panels: () => panels,
      relations: () => [], note: () => null, skill: () => null,
      worktreePath: () => undefined,
      setRelationContextMode: () => {},
      setTitleFromAgent: () => {},
      onChange: () => () => {},
    },
    resolveCheckout: async (cwd) => cwd ?? '/repo',
    snapshot: async () => ({ nameByPid: new Map(), childrenByPid: new Map() }),
    notify: () => {},
  }, () => terminal.terminals)
  starter = {
    start: vi.fn(async () => ({ panelId: 'new', agentId: 'codex' as const })),
    types: vi.fn(async () => []),
    starting: vi.fn(() => []),
  }
  handlers = createAgentApiHandlers(agents, starter)
})

afterEach(() => {
  agents.dispose()
  rmSync(dir, { recursive: true, force: true })
})

async function rpcError(promise: unknown): Promise<string> {
  try { await promise } catch (error) {
    expect(isRpcError(error)).toBe(true)
    return (error as Error).message
  }
  throw new Error('expected an error')
}

describe('cate.agent.*', () => {
  it('lists live agents, never an idle terminal', async () => {
    terminal.set('term', { status: 'running', canReceivePrompt: false })
    terminal.set('idle-shell', { status: 'notRunning', present: false })
    expect(await handlers.list({}, ctx())).toEqual([
      { panelId: 'term', title: 'Backend', agentId: 'codex', agentName: 'Codex', state: 'running', canReceivePrompt: false, prompts: [] },
    ])
  })

  it('lists an agent from the moment its CLI opens, before any hook, and takes prompts for it', async () => {
    terminal.set('term', { status: 'notRunning', present: true, canReceivePrompt: false })
    expect(await handlers.list({}, ctx())).toEqual([
      { panelId: 'term', title: 'Backend', agentId: 'codex', agentName: 'Codex', state: 'starting', canReceivePrompt: false, prompts: [] },
    ])
    const waiting = handlers.wait({ panelIds: ['term'], timeoutSeconds: 5 }, ctx())
    await expect(handlers.send({ targetPanelId: 'term', prompt: 'go' }, ctx())).resolves.toEqual({ promptId: expect.any(String), state: 'queued' })
    terminal.set('term', { status: 'waitingForInput', present: true, canReceivePrompt: true })
    await vi.waitFor(() => expect(terminal.terminals.send).toHaveBeenCalledWith('term', 'go', []))
    terminal.set('term', { status: 'running', canReceivePrompt: false })
    terminal.set('term', { status: 'waitingForInput', canReceivePrompt: true })
    await expect(waiting).resolves.toMatchObject({ timedOut: false, agents: [{ panelId: 'term', state: 'waitingForInput' }] })
  })

  it('refuses a prompt no hook could confirm, saying why', async () => {
    terminal.set('term', { status: 'notRunning', present: true, canReceivePrompt: false, hooksMissing: true })
    await expect(rpcError(handlers.send({ targetPanelId: 'term', prompt: 'go' }, ctx()))).resolves.toMatch(/^agent-integration-off/)
    terminal.set('term', { status: 'notRunning', present: true, canReceivePrompt: false, hooksOutside: true })
    await expect(rpcError(handlers.send({ targetPanelId: 'term', prompt: 'go' }, ctx()))).resolves.toMatch(/^agent-outside-workspace/)
  })

  it('reads the panel\'s conversation', async () => {
    terminal.set('term', { session: { agentId: 'codex', sessionId: 's', cwd: '/repo' } })
    await expect(handlers.read({ panelId: 'term' }, ctx())).resolves.toMatchObject({
      panelId: 'term', session: { sessionId: 's' }, messages: [{ role: 'user', text: 'hello' }],
    })
    terminal.set('term-2', { status: 'running' })
    await expect(rpcError(handlers.read({ panelId: 'term-2' }, ctx()))).resolves.toBe('no-agent-session')
    await expect(rpcError(handlers.read({ panelId: 'none' }, ctx()))).resolves.toBe('agent-panel-not-found')
  })

  it('takes a prompt and shows its outcome as the panel\'s prompts', async () => {
    terminal.set('term', { status: 'running', canReceivePrompt: false })
    // Busy is no refusal: it waits for the agent.
    const { promptId } = await handlers.send({ targetPanelId: 'term', prompt: 'go' }, ctx()) as { promptId: string }
    expect(terminal.terminals.send).not.toHaveBeenCalled()
    expect(await handlers.list({}, ctx())).toMatchObject([{ panelId: 'term', prompts: [{ id: promptId, text: 'go', state: 'queued' }] }])
    // Typed and not taken: read shows it failed, with why.
    vi.mocked(terminal.terminals.send).mockResolvedValueOnce({ ok: false, error: 'agent-prompt-not-taken', typed: true })
    terminal.set('term', { status: 'waitingForInput', canReceivePrompt: true, session: { agentId: 'codex', sessionId: 's', cwd: '/repo' } })
    expect(terminal.terminals.send).toHaveBeenCalledWith('term', 'go', [])
    await vi.waitFor(async () => expect((await handlers.read({ panelId: 'term' }, ctx()) as { prompts: unknown }).prompts)
      .toEqual([{ id: promptId, text: 'go', state: 'failed', error: 'agent-prompt-not-taken' }]))
    // Refused only when nothing could ever take it.
    terminal.set('gone', { status: 'waitingForInput', present: false })
    await expect(rpcError(handlers.send({ targetPanelId: 'gone', prompt: 'go' }, ctx()))).resolves.toBe('agent-not-running')
  })

  it('sends from the CLI and from a client through the same function, with the same result', async () => {
    terminal.set('term', { status: 'running', canReceivePrompt: false })
    const impl = agentsCapabilityImpl(agents, starter, {} as never)
    const fromCli = await handlers.send({ targetPanelId: 'term', prompt: 'one' }, ctx()) as { promptId: string }
    const fromClient = await impl.send({ panelId: 'term', prompt: 'two' }, {} as never)
    expect(fromCli).toEqual({ promptId: expect.any(String), state: 'queued' })
    expect(fromClient).toEqual({ promptId: expect.any(String), state: 'queued' })
    expect(agents.prompts.of('term').map((prompt) => [prompt.id, prompt.text, prompt.state]))
      .toEqual([[fromCli.promptId, 'one', 'queued'], [fromClient.promptId, 'two', 'queued']])
  })

  it('says whether a prompt was sent, waits for the turn, or interrupts it', async () => {
    terminal.set('term', { status: 'running', canReceivePrompt: false })
    await expect(handlers.send({ targetPanelId: 'term', prompt: 'later' }, ctx())).resolves.toMatchObject({ state: 'queued' })
    expect(terminal.terminals.interrupt).not.toHaveBeenCalled()
    await expect(handlers.send({ targetPanelId: 'term', prompt: 'stop', now: true }, ctx())).resolves.toMatchObject({ state: 'interrupting' })
    // Once the turn that just started runs.
    await vi.waitFor(() => expect(terminal.terminals.interrupt).toHaveBeenCalledWith('term'), { timeout: 3000 })
    expect(agents.prompts.of('term').map(({ text }) => text)).toEqual(['stop', 'later'])
    terminal.set('idle', { status: 'waitingForInput', canReceivePrompt: true })
    await expect(handlers.send({ targetPanelId: 'idle', prompt: 'go' }, ctx())).resolves.toMatchObject({ state: 'sent' })
  })

  it('takes a prompt back from the CLI and from a client through the same function', async () => {
    terminal.set('term', { status: 'running', canReceivePrompt: false })
    const impl = agentsCapabilityImpl(agents, starter, {} as never)
    const one = await handlers.send({ targetPanelId: 'term', prompt: 'one' }, ctx()) as { promptId: string }
    const two = await impl.send({ panelId: 'term', prompt: 'two', attachments: ['/data/photo.jpg'] }, {} as never)
    await expect(handlers.withdraw({ targetPanelId: 'term', promptId: two.promptId }, ctx())).resolves.toEqual({ prompt: 'two', attachments: ['/data/photo.jpg'] })
    await expect(Promise.resolve(impl.withdraw({ panelId: 'term', promptId: one.promptId }, {} as never))).resolves.toEqual({ prompt: 'one', attachments: [] })
    expect(agents.prompts.of('term')).toEqual([])
    await expect(rpcError(handlers.withdraw({ targetPanelId: 'term', promptId: one.promptId }, ctx()))).resolves.toBe('prompt-not-found')
    await expect(rpcError(Promise.resolve().then(() => impl.withdraw({ panelId: 'term', promptId: one.promptId }, {} as never)))).resolves.toBe('prompt-not-found')
  })

  it('waits until the prompts sent went out, or one was not taken', async () => {
    terminal.set('term', { status: 'running', canReceivePrompt: false })
    await handlers.send({ targetPanelId: 'term', prompt: 'go' }, ctx())
    let done = false
    const waiting = handlers.wait({ panelIds: ['term'], timeoutSeconds: 5 }, ctx())
    void Promise.resolve(waiting).then(() => { done = true })
    let settle = (_: { ok: false; error: string; typed: true }) => {}
    vi.mocked(terminal.terminals.send).mockImplementationOnce(() => new Promise((resolve) => { settle = resolve }))
    terminal.set('term', { status: 'waitingForInput', canReceivePrompt: true })
    // At its prompt, but the prompt is on its way: not ready yet.
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(done).toBe(false)
    settle({ ok: false, error: 'agent-prompt-not-taken', typed: true })
    await expect(waiting).resolves.toMatchObject({ timedOut: false, agents: [{ prompts: [{ text: 'go', state: 'failed' }] }] })
  })

  it('ends the wait when the agent asks what only a person can answer, and says so', async () => {
    terminal.set('term', { status: 'running', canReceivePrompt: false })
    const waiting = handlers.wait({ panelIds: ['term'], timeoutSeconds: 5 }, ctx())
    terminal.set('term', { status: 'waitingForInput', canReceivePrompt: false, activity: { kind: 'asking', message: 'rm -rf build' } })
    await expect(waiting).resolves.toMatchObject({ timedOut: false, agents: [{ panelId: 'term', blocked: expect.stringMatching(/^agent-asks: rm -rf build/) }] })
    // A prompt still waits for the answer: it is no refusal.
    await expect(handlers.send({ targetPanelId: 'term', prompt: 'go' }, ctx())).resolves.toMatchObject({ state: 'queued' })
  })

  it('waits on through the moment between a turn and the next one', async () => {
    terminal.set('term', { status: 'running', canReceivePrompt: false })
    let done = false
    const waiting = Promise.resolve(handlers.wait({ panelIds: ['term'], timeoutSeconds: 10 }, ctx())).then((result) => { done = true; return result })
    terminal.set('term', { status: 'waitingForInput', canReceivePrompt: true })
    await new Promise((resolve) => setTimeout(resolve, 100))
    terminal.set('term', { status: 'running', canReceivePrompt: false })
    await new Promise((resolve) => setTimeout(resolve, AGENT_WAIT_SETTLE_MS + 200))
    expect(done).toBe(false)
    terminal.set('term', { status: 'waitingForInput', canReceivePrompt: true })
    await expect(waiting).resolves.toMatchObject({ timedOut: false })
  })

  it('tells a terminal with no agent apart from a missing panel', async () => {
    terminal.set('idle-shell', { status: 'notRunning', present: false })
    await expect(rpcError(handlers.send({ targetPanelId: 'idle-shell', prompt: 'go' }, ctx()))).resolves.toMatch(/^no-agent-in-terminal/)
    await expect(rpcError(handlers.send({ targetPanelId: 'none', prompt: 'go' }, ctx()))).resolves.toBe('agent-panel-not-found')
    await expect(rpcError(handlers.wait({ panelIds: ['idle-shell'], timeoutSeconds: 5 }, ctx()))).resolves.toMatch(/^no-agent-in-terminal: start one there with cate agent start --panel idle-shell/)
  })

  it('lists a started agent as starting and waits for it until its CLI is up', async () => {
    vi.mocked(starter.starting).mockReturnValue([{ panelId: 'term', agentId: 'codex' }])
    expect(await handlers.list({}, ctx())).toEqual([
      { panelId: 'term', title: 'Backend', agentId: 'codex', agentName: 'Codex', state: 'starting', canReceivePrompt: false, prompts: [] },
    ])
    await expect(rpcError(handlers.interrupt({ targetPanelId: 'term' }, ctx()))).resolves.toMatch(/^agent-starting/)
    // A prompt waits for it, as for any agent not at its prompt yet.
    const { promptId } = await handlers.send({ targetPanelId: 'term', prompt: 'go' }, ctx()) as { promptId: string }
    await expect(handlers.withdraw({ targetPanelId: 'term', promptId }, ctx())).resolves.toMatchObject({ prompt: 'go' })

    const waiting = handlers.wait({ panelIds: ['term'], timeoutSeconds: 5 }, ctx())
    vi.mocked(starter.starting).mockReturnValue([])
    terminal.set('term', { status: 'waitingForInput', canReceivePrompt: true })
    await expect(waiting).resolves.toMatchObject({ timedOut: false, agents: [{ panelId: 'term', state: 'waitingForInput' }] })
  })

  it('waits until every named agent can take a prompt', async () => {
    terminal.set('term', { status: 'running', canReceivePrompt: false })
    const waiting = handlers.wait({ panelIds: ['term'], timeoutSeconds: 5 }, ctx())
    terminal.set('term', { status: 'waitingForInput', canReceivePrompt: true })
    await expect(waiting).resolves.toMatchObject({ timedOut: false, agents: [{ panelId: 'term', state: 'waitingForInput' }] })
    await expect(rpcError(handlers.wait({ panelIds: ['gone'], timeoutSeconds: 5 }, ctx()))).resolves.toBe('agent-panel-not-found')
  })

  it.each([
    [{ hooksMissing: true }, 'agent-integration-off'],
    [{ hooksOutside: true }, 'agent-outside-workspace'],
    [{ hooksUnconfirmed: true }, 'agent-integration-unconfirmed'],
  ] as const)('a wait ends with why when only a person can go on: %o', async (issue, code) => {
    terminal.set('term', { status: 'notRunning', present: true, canReceivePrompt: false })
    const waiting = handlers.wait({ panelIds: ['term'], timeoutSeconds: 5 }, ctx())
    terminal.set('term', { status: 'notRunning', present: true, canReceivePrompt: false, ...issue })
    await expect(waiting).resolves.toMatchObject({ timedOut: false, agents: [{ panelId: 'term', blocked: expect.stringContaining(code) }] })
  })

  it('a prompt for unconfirmed hooks waits: they may still turn out to work', async () => {
    terminal.set('term', { status: 'notRunning', present: true, canReceivePrompt: false, hooksUnconfirmed: true })
    await handlers.send({ targetPanelId: 'term', prompt: 'go' }, ctx())
    expect(terminal.terminals.send).not.toHaveBeenCalled()
    terminal.set('term', { status: 'waitingForInput', canReceivePrompt: true })
    expect(terminal.terminals.send).toHaveBeenCalledWith('term', 'go', [])
  })

  it('times out with the current states', async () => {
    vi.useFakeTimers()
    try {
      terminal.set('term', { status: 'running', canReceivePrompt: false })
      const waiting = handlers.wait({ panelIds: ['term'], timeoutSeconds: 5 }, ctx())
      await vi.advanceTimersByTimeAsync(5_000)
      await expect(waiting).resolves.toMatchObject({ timedOut: true, agents: [{ state: 'running' }] })
    } finally {
      vi.useRealTimers()
    }
  })
})

describe('cate.agent.start', () => {
  it('starts for the calling panel, on the canvas it names', async () => {
    await handlers.start({ prompt: 'Fix it', canvasPanelId: 'canvas', position: { x: 10, y: 20 } }, ctx())
    expect(starter.start).toHaveBeenCalledWith('supervisor', { prompt: 'Fix it', placement: { near: 'canvas', position: { x: 10, y: 20 } } })
  })

  it('leaves the place to the starter without a canvas, and starts for a client without a panel', async () => {
    await handlers.start({ prompt: 'Fix it', agentId: 'codex' }, ctx({ kind: 'client', panelId: undefined }))
    expect(starter.start).toHaveBeenCalledWith(undefined, { prompt: 'Fix it', agentId: 'codex' })
  })
})

describe('agents capability', () => {
  it('streams every agent panel\'s state as a snapshot, then changes', () => {
    terminal.set('term', { status: 'running' })
    const events: unknown[] = []
    const impl = agentsCapabilityImpl(agents, {} as never, {} as never)
    const stop = impl.panels(undefined as never, { emit: (event: unknown) => events.push(event) } as never, {} as never)
    terminal.set('term-2', { status: 'running' })
    expect(events).toEqual([
      { kind: 'snapshot', rev: 0, snapshot: { term: expect.objectContaining({ panelId: 'term' }) } },
      { kind: 'change', rev: 1, change: { 'term-2': expect.objectContaining({ status: 'running' }) } },
    ])
    ;(stop as () => void)()
  })

  it('streams a panel that starts to wait only once the wait lasted', () => {
    vi.useFakeTimers()
    try {
      terminal.set('term', { status: 'running' })
      const events: Array<{ kind: string; change?: Record<string, PanelAgentState | null> }> = []
      const impl = agentsCapabilityImpl(agents, {} as never, {} as never)
      const stop = impl.panels(undefined as never, { emit: (event: never) => events.push(event) } as never, {} as never)
      terminal.set('term', { status: 'waitingForInput', canReceivePrompt: true })
      expect(events.map((event) => event.kind)).toEqual(['snapshot'])
      // Ended in time (a queued prompt): never streamed.
      terminal.set('term', { status: 'running' })
      terminal.set('term', { status: 'waitingForInput', canReceivePrompt: true })
      vi.advanceTimersByTime(AGENT_WAIT_SETTLE_MS)
      expect(events.slice(1)).toEqual([{ kind: 'change', rev: 1, change: { term: expect.objectContaining({ status: 'waitingForInput' }) } }])
      // The runtime itself reads the state as it is.
      expect(agents.panels.state('term')?.status).toBe('waitingForInput')
      ;(stop as () => void)()
    } finally {
      vi.useRealTimers()
    }
  })

  it('reports running agents as busy', () => {
    terminal.set('term', { status: 'running' })
    terminal.set('term-2', {})
    expect(agentsCapabilityImpl(agents, {} as never, {} as never).busy(undefined as never, {} as never)).toEqual({ panelIds: ['term'] })
  })
})
