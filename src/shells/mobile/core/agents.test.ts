import { afterEach, describe, expect, it, vi } from 'vitest'
import { setWorkspaceResolver } from '@kernel/rpc/client'
import { RpcError, type ChannelEvent } from '@kernel/rpc/contract'
import { fakeStream } from '@services/agents/client/testing'
import type { AgentConversation, AgentConversationChange, AgentPanelStates, AgentPanelStatesChange, PanelAgentState, AgentTypeInfo } from '@services/agents/contract'
import type { NotificationEvent } from '@workspace/notifications/contract'
import type { MobileBridge, MobileNotification, MobileViewEvent } from '../contract'
import type { MobileClient } from './boot'
import { registerPanelDefinitions } from '@client/host'
import { setClientAttentive } from '@client/document'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { AGENT_ERROR_WORDS, PROMPT_NOT_TAKEN } from '@services/agents/contract'
import { declareErrorWords } from '@kernel/interaction'
import { createActionHandlers, agentWorktreeName } from './actions'
import { createMobileAgents } from './agents'
import { createMobileConversations } from './conversations'
import { add, attachTestWorkspace, buildDocument } from '../../../test/clientWorkspace'
import { MAIN_WINDOW } from '@workspace/document/contract'

// As the client core does when it starts.
declareErrorWords(AGENT_ERROR_WORDS)

const tick = () => new Promise((resolve) => setTimeout(resolve, 0))

const state = (patch: Partial<PanelAgentState> = {}): PanelAgentState => ({
  panelId: 'p1', agentId: 'claude-code', agentName: 'Claude Code', label: 'Claude Code', status: 'running',
  present: true, canReceivePrompt: false, session: { agentId: 'claude-code', sessionId: 's', cwd: '/repo/.cate/worktrees/a' }, ...patch,
})

function setup(options: { active?: boolean } = {}) {
  setClientAttentive(options.active ?? false)
  const panels = fakeStream<ChannelEvent<AgentPanelStates, AgentPanelStatesChange>>()
  const notifications = fakeStream<NotificationEvent>()
  const runtime = {
    agents: {
      panels: () => panels.sub,
      start: vi.fn(async () => ({ panelId: 'new', agentId: 'codex' })),
    },
    notifications: { events: () => notifications.sub },
  }
  const stopResolver = setWorkspaceResolver((id) => (id === 'ws' ? (runtime as never) : null))
  let open = true
  const openListeners = new Set<() => void>()
  const connection = {
    workspaceId: 'ws',
    idOnMachine: 'w1',
    machine: { target: { kind: 'paired', machineId: 'mmmmmmmmmmmmmmmm' } },
    runtime,
    getState: () => ({ kind: 'connected' }),
    subscribe: () => () => {},
  }
  const setOpen = (next: boolean) => {
    open = next
    for (const listener of [...openListeners]) listener()
  }
  const client = {
    connections: {
      getSnapshot: () => (open ? [connection] : []),
      get: () => connection,
      subscribe: (listener: () => void) => { openListeners.add(listener); return () => { openListeners.delete(listener) } },
    },
    settings: { get: (key: string) => ({ notificationsEnabled: true, notifyOnlyWhenUnfocused: true } as Record<string, boolean>)[key] },
  } as unknown as MobileClient
  const shown: MobileNotification[] = []
  const withdrawn: string[] = []
  const bridge = (async (method: string, params: MobileNotification) => {
    if (method === 'notification.show') shown.push(params)
    if (method === 'notification.withdraw') withdrawn.push((params as unknown as { id: string }).id)
    return null
  }) as MobileBridge
  const agents = createMobileAgents(client, bridge)
  // The document names each agent's panel.
  const ws = attachTestWorkspace('ws', buildDocument([add('p1', { to: 'window', windowId: MAIN_WINDOW })]))
  const stop = () => { ws.detach(); stopResolver() }
  return { agents, panels, notifications, runtime, shown, withdrawn, stopResolver: stop, setOpen }
}

let cleanup = () => {}
afterEach(() => { cleanup(); setClientAttentive(true) })

describe('mobile agents', () => {
  it('shows each agent with what it asked for, and hands its notification to the app', async () => {
    const t = setup()
    cleanup = t.stopResolver
    t.panels.emit({ kind: 'snapshot', rev: 0, snapshot: { p1: state() } })
    expect(t.agents.agents('ws')).toMatchObject([{ panelId: 'p1', phase: 'running', attention: null, checkout: '/repo/.cate/worktrees/a', changedLines: null, hooks: null }])

    t.notifications.emit({ kind: 'agent.needsPermission', panelId: 'p1', title: 'Claude Code needs permission', body: 'Bash: npm test' })
    t.panels.emit({ kind: 'change', rev: 1, change: { p1: state({ status: 'waitingForInput' }) } })
    await tick()
    expect(t.agents.agents('ws')[0]).toMatchObject({ phase: 'blocked', attention: 'Bash: npm test' })
    await vi.waitFor(() => expect(t.shown).toHaveLength(1))
    expect(t.shown).toEqual([{
      id: 'mmmmmmmmmmmmmmmm.w1.p1', workspaceId: 'ws', panelId: 'p1', kind: 'agent.needsPermission',
      title: 'Claude Code needs permission', body: 'Bash: npm test',
    }])

    // Back at work, the request is answered and its banner withdrawn.
    t.panels.emit({ kind: 'change', rev: 2, change: { p1: state({ status: 'running' }) } })
    expect(t.agents.agents('ws')[0].attention).toBeNull()
    expect(t.withdrawn).toEqual(['mmmmmmmmmmmmmmmm.w1.p1'])
  })

  it('hands on sent messages under ids of their own, as their pushes have, without marking the agent or withdrawing them', async () => {
    const t = setup()
    cleanup = t.stopResolver
    t.panels.emit({ kind: 'snapshot', rev: 0, snapshot: { p1: state({ status: 'waitingForInput' }) } })
    t.notifications.emit({ kind: 'agent.needsPermission', panelId: 'p1', title: 'Claude Code needs permission', body: 'Bash: npm test' })
    for (const id of ['a', 'b']) t.notifications.emit({ kind: 'message.sent', id, panelId: 'p1', title: 'Build', body: 'Done' })
    // The message is no request of the agent's.
    expect(t.agents.agents('ws')[0].attention).toBe('Bash: npm test')
    await vi.waitFor(() => expect(t.shown).toHaveLength(3))
    expect(t.shown.map((n) => n.id)).toEqual(['mmmmmmmmmmmmmmmm.w1.p1', 'mmmmmmmmmmmmmmmm.w1.msg.a', 'mmmmmmmmmmmmmmmm.w1.msg.b'])
    expect(t.shown[1]).toMatchObject({ kind: 'message.sent', panelId: 'p1', title: 'Build', body: 'Done' })

    t.panels.emit({ kind: 'change', rev: 1, change: { p1: state({ status: 'running' }) } })
    expect(t.withdrawn).toEqual(['mmmmmmmmmmmmmmmm.w1.p1'])
  })

  it('keeps the banner of a reply while what the agent started still runs', async () => {
    const t = setup()
    cleanup = t.stopResolver
    const background = [{ id: 'b', kind: 'command' as const, title: 'Build', startedAt: new Date(0).toISOString() }]
    t.panels.emit({ kind: 'snapshot', rev: 0, snapshot: { p1: state() } })
    t.notifications.emit({ kind: 'agent.needsInput', panelId: 'p1', title: 'Claude Code needs input', body: 'Claude Code has replied. 1 command is still running.' })
    t.panels.emit({ kind: 'change', rev: 1, change: { p1: state({ status: 'waitingForInput', canReceivePrompt: true, background }) } })
    await vi.waitFor(() => expect(t.shown).toHaveLength(1))
    expect(t.agents.agents('ws')[0]).toMatchObject({ phase: 'running', attention: null })
    expect(t.withdrawn).toEqual([])
  })

  it('carries what the agent status line shows: changed lines and a hooks issue', () => {
    const t = setup()
    cleanup = t.stopResolver
    t.panels.emit({ kind: 'snapshot', rev: 0, snapshot: { p1: state({ changedLines: { additions: 42, deletions: 8 }, hooksMissing: true }) } })
    expect(t.agents.agents('ws')[0]).toMatchObject({
      changedLines: { additions: 42, deletions: 8 },
      hooks: { issue: 'off', label: 'Cate integration off', text: 'Claude Code runs without Cate integration, so its status and connected panels do not reach Cate.' },
    })
  })

  it('hands a notification to the app also while it is in front: the app knows which agent is on screen', async () => {
    const t = setup({ active: true })
    cleanup = t.stopResolver
    t.panels.emit({ kind: 'snapshot', rev: 0, snapshot: { p1: state({ status: 'waitingForInput', canReceivePrompt: true }) } })
    t.notifications.emit({ kind: 'agent.needsInput', panelId: 'p1', title: 'Claude Code needs input', body: 'Waiting.' })
    await vi.waitFor(() => expect(t.shown).toHaveLength(1))
    // Done, not asking: it says no more than that it waits.
    expect(t.agents.agents('ws')[0].attention).toBeNull()
  })

  it('hands a question to the app with the id a typed reply answers it by', async () => {
    const t = setup()
    cleanup = t.stopResolver
    t.panels.emit({ kind: 'snapshot', rev: 0, snapshot: { p1: state({ status: 'waitingForInput' }) } })
    t.notifications.emit({ kind: 'agent.question', panelId: 'p1', title: 'Claude Code has a question', body: 'Which branch?', askId: 'q1' })
    expect(t.agents.agents('ws')[0]).toMatchObject({ phase: 'blocked', attention: 'Which branch?' })
    await vi.waitFor(() => expect(t.shown).toMatchObject([{ kind: 'agent.question', askId: 'q1' }]))
  })

  it('says what every agent that asks waits for, also one that asked before the phone was there', () => {
    const t = setup()
    cleanup = t.stopResolver
    t.panels.emit({ kind: 'snapshot', rev: 0, snapshot: { p1: state({ status: 'waitingForInput' }) } })
    expect(t.agents.agents('ws')[0]).toMatchObject({ phase: 'blocked', attention: 'Claude Code is waiting for your answer.' })
    t.panels.emit({ kind: 'change', rev: 1, change: { p1: state({ status: 'waitingForInput', canReceivePrompt: true }) } })
    expect(t.agents.agents('ws')[0]).toMatchObject({ phase: 'attention', attention: null })
  })

  it('keeps what an agent asked for while the phone is not in its workspace', async () => {
    const t = setup()
    cleanup = t.stopResolver
    t.panels.emit({ kind: 'snapshot', rev: 0, snapshot: { p1: state({ status: 'waitingForInput' }) } })
    t.notifications.emit({ kind: 'agent.needsPermission', panelId: 'p1', title: 'Claude Code needs permission', body: 'Which branch?' })
    const { since } = t.agents.agents('ws')[0]
    t.setOpen(false)
    expect(t.agents.agents('ws')).toEqual([])
    await new Promise((resolve) => setTimeout(resolve, 5))
    t.setOpen(true)
    t.panels.emit({ kind: 'snapshot', rev: 0, snapshot: { p1: state({ status: 'waitingForInput' }) } })
    expect(t.agents.agents('ws')[0]).toMatchObject({ attention: 'Which branch?', since })
  })
})

describe('mobile actions', () => {
  it('follows a conversation as deltas, with the prompts the runtime keeps', async () => {
    const conversation = fakeStream<ChannelEvent<AgentConversation, AgentConversationChange>>()
    const send = vi.fn(async (_: unknown) => ({ promptId: 'a' }))
    const withdraw = vi.fn(async () => ({ prompt: 'later', attachments: ['/data/photo.jpg'] }))
    const interrupt = vi.fn(async () => { throw new Error('agent-not-running') })
    const answer = vi.fn(async (_: unknown) => ({ ok: true }))
    // Earlier tests' agent panel mirrors follow the resolver too.
    const runtime = { agents: { panels: () => fakeStream().sub, conversation: vi.fn(() => conversation.sub), send, withdraw, interrupt, answer } }
    const cleanupResolver = setWorkspaceResolver((id) => (id === 'ws' ? (runtime as never) : null))
    const events: MobileViewEvent[] = []
    const bridge = (async (method: string, params: { json: string }) => {
      if (method === 'view.event') events.push(JSON.parse(params.json) as MobileViewEvent)
      return null
    }) as MobileBridge
    try {
      const actions = createActionHandlers(createMobileConversations(bridge))
      await actions['agents.watch']({ viewId: 'v', workspaceId: 'ws', panelId: 'p1' })
      expect(runtime.agents.conversation).toHaveBeenCalledWith({ panelId: 'p1', latest: 10 }, { resume: true })
      conversation.emit({ kind: 'snapshot', rev: 0, snapshot: {
        generation: 0,
        status: 'waitingForInput',
        canReceivePrompt: true,
        messages: [{ role: 'user', text: 'Say hi', createdAt: '2026-01-01T00:00:01.000Z' }, { role: 'assistant', text: 'Hi.' }],
        steps: [],
        stepsSince: '2026-01-01T00:00:00.000Z',
        prompts: [],
      } })
      expect(events.at(-1)).toEqual({
        kind: 'chat', generation: 0, loaded: true, status: 'waitingForInput', canReceivePrompt: true, queued: [], failed: [], turn: null, now: null, ask: null, from: 0, earlier: false,
        items: [
          { kind: 'prompt', id: 'm0', text: 'Say hi', sent: true },
          { kind: 'reply', id: 'm1', text: 'Hi.' },
        ],
      })

      await expect(actions['agents.send']({ workspaceId: 'ws', panelId: 'p1', prompt: 'go' })).resolves.toEqual({ ok: true })
      expect(send).toHaveBeenCalledWith({ panelId: 'p1', prompt: 'go', now: true })
      // The runtime says it is on its way.
      conversation.emit({ kind: 'change', rev: 1, change: { prompts: [{ id: 'a', text: 'go', attachments: [], state: 'sending' }] } })
      expect(events.at(-1)).toMatchObject({ turn: { state: 'sending' }, from: 2, items: [{ kind: 'prompt', id: 'm2', text: 'go', sent: false }] })

      // Taken, and the turn shows with the prompt: one event, the same item sent.
      conversation.emit({ kind: 'change', rev: 2, change: {
        status: 'running', canReceivePrompt: false, prompts: [], from: 2, messages: [{ role: 'user', text: 'go', createdAt: '2026-01-01T00:00:02.000Z' }],
      } })
      expect(events.at(-1)).toEqual({
        kind: 'chat', generation: 0, loaded: true, status: 'running', canReceivePrompt: false, queued: [], failed: [], turn: { state: 'working' }, now: { kind: 'thinking', text: 'Thinking' }, ask: null, from: 2, earlier: false,
        items: [{ kind: 'prompt', id: 'm2', text: 'go', sent: true }],
      })

      // A step of the running turn shows at its end.
      const step = { id: 'c', state: 'done' as const, tool: 'Bash', subject: 'npm test', at: '2026-01-01T00:00:05.000Z' }
      conversation.emit({ kind: 'change', rev: 3, change: { stepsFrom: 0, steps: [step] } })
      expect(events.at(-1)).toMatchObject({ from: 3, items: [{ kind: 'steps', id: 's3', steps: [step], ghost: false }] })

      // Sent while it works: the runtime interrupts the agent for it, and shows
      // every chat what goes now and what an agent queued.
      await expect(actions['agents.send']({ workspaceId: 'ws', panelId: 'p1', prompt: 'later', attachments: ['/data/photo.jpg'] }))
        .resolves.toEqual({ ok: true })
      expect(send).toHaveBeenLastCalledWith({ panelId: 'p1', prompt: 'later', now: true, attachments: ['/data/photo.jpg'] })
      conversation.emit({ kind: 'change', rev: 4, change: { prompts: [
        { id: 'q1', text: 'later', attachments: ['/data/photo.jpg'], state: 'queued', now: true },
        { id: 'q2', text: '', attachments: ['/data/photo.jpg'], state: 'queued' },
      ] } })
      expect(events.at(-1)).toMatchObject({ queued: [{ id: 'q1', text: 'later', now: true }, { id: 'q2', text: 'See the attached files.' }], from: 4, items: [] })
      await expect(actions['agents.withdraw']({ workspaceId: 'ws', panelId: 'p1', promptId: 'q1' }))
        .resolves.toEqual({ prompt: 'later', attachments: ['/data/photo.jpg'] })
      expect(withdraw).toHaveBeenCalledWith({ panelId: 'p1', promptId: 'q1' })

      // Not taken: the chat shows it failed, with what to do.
      conversation.emit({ kind: 'change', rev: 5, change: { prompts: [{ id: 'b', text: 'again', attachments: [], state: 'failed', error: 'agent-prompt-not-taken: no turn' }] } })
      expect(events.at(-1)).toMatchObject({ queued: [], failed: [{ id: 'b', text: 'again', message: PROMPT_NOT_TAKEN }] })
      // Refused only when no agent can take it.
      send.mockRejectedValueOnce(new RpcError('gone', 'agent-not-running'))
      await expect(actions['agents.send']({ workspaceId: 'ws', panelId: 'p1', prompt: 'again' }))
        .resolves.toEqual({ ok: false, message: 'The agent is not running.' })

      // What it asks shows while it asks, and is answered here.
      const ask = { id: 'k', kind: 'permission' as const, request: 'npm test' }
      const asking = { kind: 'asking' as const, text: 'npm test' }
      const activity = { kind: 'asking' as const, message: 'npm test' }
      conversation.emit({ kind: 'change', rev: 6, change: { status: 'waitingForInput', activity, ask } })
      expect(events.at(-1)).toMatchObject({ turn: null, now: asking, ask })
      const given = { workspaceId: 'ws', panelId: 'p1', askId: 'k', answer: { kind: 'allow' as const } }
      await expect(actions['agents.answer'](given)).resolves.toEqual({ ok: true })
      expect(answer).toHaveBeenCalledWith({ panelId: 'p1', askId: 'k', answer: { kind: 'allow' } })
      answer.mockRejectedValueOnce(new RpcError('rejected', 'It was answered in its terminal meanwhile.'))
      await expect(actions['agents.answer'](given)).resolves.toEqual({ ok: false, message: 'It was answered in its terminal meanwhile.' })
      // The next one alike is another to answer; then only the terminal can.
      conversation.emit({ kind: 'change', rev: 7, change: { ask: { ...ask, id: 'l' } } })
      expect(events.at(-1)).toMatchObject({ ask: { id: 'l' } })
      conversation.emit({ kind: 'change', rev: 8, change: { ask: null } })
      expect(events.at(-1)).toMatchObject({ now: asking, ask: null })

      await expect(actions['agents.interrupt']({ workspaceId: 'ws', panelId: 'p1' }))
        .resolves.toEqual({ ok: false, message: 'The agent is not running.' })
      expect(interrupt).toHaveBeenCalledWith({ panelId: 'p1' })
      await actions['agents.unwatch']({ viewId: 'v' })
      expect(conversation.sub.cancel).toHaveBeenCalled()
    } finally {
      cleanupResolver()
    }
  })

  it('starts an agent through the agents capability, on the canvas picked', async () => {
    const t = setup()
    cleanup = t.stopResolver
    registerPanelDefinitions(PANEL_DEFINITIONS)
    const actions = createActionHandlers(createMobileConversations((async () => null) as MobileBridge))
    const { width, height } = PANEL_DEFINITIONS.find((definition) => definition.type === 'terminal')!.defaultSize
    await expect(actions['agents.start']({
      workspaceId: 'ws', prompt: 'Fix it', agentId: 'codex', worktree: false,
      placement: { canvasPanelId: 'canvas', point: { x: 1000, y: 500 } },
    })).resolves.toEqual({ ok: true, panelId: 'new' })
    expect(t.runtime.agents.start).toHaveBeenLastCalledWith({
      prompt: 'Fix it', agentId: 'codex', canvasPanelId: 'canvas', position: { x: 1000 - width / 2, y: 500 - height / 2 },
    })
    await actions['agents.start']({ workspaceId: 'ws', prompt: 'Fix it', agentId: 'codex', worktree: true })
    expect(t.runtime.agents.start).toHaveBeenLastCalledWith({
      prompt: 'Fix it', agentId: 'codex', newWorktree: expect.stringMatching(/^agent-fix-it-/),
    })
    await actions['agents.start']({ workspaceId: 'ws', prompt: '', attachments: ['/data/photo.jpg'], agentId: 'codex', worktree: false })
    expect(t.runtime.agents.start).toHaveBeenLastCalledWith({ prompt: '', attachments: ['/data/photo.jpg'], agentId: 'codex' })
  })

  it('names a new agent worktree after its prompt', () => {
    expect(agentWorktreeName('Fix the flaky login test!', 'x1y2')).toBe('agent-fix-the-flaky-login-test-x1y2')
    expect(agentWorktreeName('???', 'x1y2')).toBe('agent-work-x1y2')
  })
})

it('reads current agent types and repository availability for the new agent composer', async () => {
  let choices: AgentTypeInfo[] = [{ agentId: 'codex', displayName: 'Codex', ready: true }]
  const types = vi.fn(async () => choices)
  const isRepo = vi.fn<() => Promise<boolean>>().mockResolvedValueOnce(true).mockResolvedValueOnce(false)
  const stop = setWorkspaceResolver((id) => id === 'ios-availability' ? ({ agents: { types }, vcs: { isRepo } }) as never : null)
  try {
    const handlers = createActionHandlers({} as never)
    expect(await handlers['agents.choices']({ workspaceId: 'ios-availability' })).toEqual({ choices, canCreateWorktree: true })
    choices = [{ ...choices[0], ready: false, setupReason: 'Sign in to this CLI in Agents settings.' }]
    expect(await handlers['agents.choices']({ workspaceId: 'ios-availability' })).toEqual({ choices, canCreateWorktree: false })
    isRepo.mockRejectedValueOnce(new Error('Workspace disconnected'))
    expect(await handlers['agents.choices']({ workspaceId: 'ios-availability' })).toEqual({ choices, canCreateWorktree: false })
    expect(types).toHaveBeenCalledTimes(3)
    expect(isRepo).toHaveBeenLastCalledWith({})
  } finally { stop() }
})
