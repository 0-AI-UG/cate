import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { agentPhase, type AgentPanelStatesChange, type PanelAgentState } from '../contract'
import { createAgentPanels, type AgentPanelSource } from './panels'
import { createSettledAgentPanels } from './settle'

const SETTLE = 1_500

function setup() {
  const states = new Map<string, PanelAgentState>()
  const listeners = new Set<(panelId: string) => void>()
  const source: AgentPanelSource = {
    state: (panelId) => states.get(panelId) ?? null,
    panelIds: () => states.keys(),
    onChange: (listener) => { listeners.add(listener); return () => { listeners.delete(listener) } },
  }
  const set = (panelId: string, state: Partial<PanelAgentState> | null) => {
    if (state) {
      states.set(panelId, {
        panelId, agentId: 'codex', agentName: 'Codex', label: 'Codex', status: 'running',
        present: true, canReceivePrompt: false, session: null, ...state,
      })
    } else states.delete(panelId)
    for (const listener of listeners) listener(panelId)
  }
  const sending = new Set<string>()
  const shown = createSettledAgentPanels(createAgentPanels(source), (panelId) => sending.has(panelId), SETTLE)
  const changes: AgentPanelStatesChange[] = []
  shown.subscribe((change) => changes.push(change))
  const phase = (panelId: string) => agentPhase(shown.all()[panelId])
  return { set, sending, shown, changes, phase }
}

const ready = { status: 'waitingForInput', canReceivePrompt: true } as const
const asks = { status: 'waitingForInput', canReceivePrompt: false } as const

describe('settled agent panels', () => {
  beforeEach(() => { vi.useFakeTimers() })
  afterEach(() => { vi.useRealTimers() })

  it('shows going to work at once', () => {
    const t = setup()
    t.set('p', { status: 'running' })
    expect(t.phase('p')).toBe('running')
  })

  it('shows a wait only once it lasted', () => {
    const t = setup()
    t.set('p', { status: 'running' })
    t.set('p', ready)
    vi.advanceTimersByTime(SETTLE - 1)
    expect(t.phase('p')).toBe('running')
    vi.advanceTimersByTime(1)
    expect(t.phase('p')).toBe('attention')
  })

  it('a just opened agent shows ready after the settle time, without a flash before', () => {
    const t = setup()
    t.set('p', { status: 'notRunning' })
    expect(t.shown.all().p).toBeUndefined()
    vi.advanceTimersByTime(SETTLE)
    expect(t.phase('p')).toBe('attention')
  })

  it('a wait that a turn ends in time never shows (queued prompt, session reported before the first turn)', () => {
    const t = setup()
    t.set('p', ready)
    vi.advanceTimersByTime(300)
    t.set('p', { status: 'running' })
    vi.advanceTimersByTime(SETTLE * 2)
    expect(t.phase('p')).toBe('running')
    expect(t.changes.every((change) => agentPhase(change.p ?? undefined) === 'running')).toBe(true)
  })

  it('a wait while a prompt is being sent never shows, however late its turn starts', () => {
    const t = setup()
    t.set('p', { status: 'running' })
    t.sending.add('p')
    t.set('p', ready)
    vi.advanceTimersByTime(SETTLE * 3)
    t.set('p', asks)
    expect(t.phase('p')).toBe('running')
    t.set('p', { status: 'running' })
    t.sending.delete('p')
    vi.advanceTimersByTime(SETTLE * 2)
    expect(t.changes).toHaveLength(1)
  })

  it('shows the wait once the prompt being sent was not taken', () => {
    const t = setup()
    t.set('p', { status: 'running' })
    t.sending.add('p')
    t.set('p', ready)
    vi.advanceTimersByTime(SETTLE * 2)
    expect(t.phase('p')).toBe('running')
    t.sending.delete('p')
    vi.advanceTimersByTime(SETTLE)
    expect(t.phase('p')).toBe('attention')
  })

  it('restarts the settle time after a break', () => {
    const t = setup()
    t.set('p', { status: 'running' })
    t.set('p', ready)
    vi.advanceTimersByTime(1_000)
    t.set('p', { status: 'running' })
    t.set('p', ready)
    vi.advanceTimersByTime(1_000)
    expect(t.phase('p')).toBe('running')
    vi.advanceTimersByTime(SETTLE - 1_000)
    expect(t.phase('p')).toBe('attention')
  })

  it('holds a question like a ready prompt', () => {
    const t = setup()
    t.set('p', { status: 'running' })
    t.set('p', asks)
    expect(t.phase('p')).toBe('running')
    vi.advanceTimersByTime(SETTLE)
    expect(t.phase('p')).toBe('blocked')
  })

  it('shows the latest state once the wait lasted', () => {
    const t = setup()
    t.set('p', { status: 'running' })
    t.set('p', ready)
    t.set('p', { ...ready, label: 'Renamed' })
    vi.advanceTimersByTime(SETTLE)
    expect(t.shown.all().p).toMatchObject({ label: 'Renamed', status: 'waitingForInput' })
  })

  it('holds a panel that already waits when it starts', () => {
    const states = new Map<string, PanelAgentState>([['p', {
      panelId: 'p', agentId: 'codex', agentName: 'Codex', label: 'Codex',
      status: 'waitingForInput', present: true, canReceivePrompt: true, session: null,
    }]])
    const source: AgentPanelSource = { state: (id) => states.get(id) ?? null, panelIds: () => states.keys(), onChange: () => () => {} }
    const shown = createSettledAgentPanels(createAgentPanels(source), () => false, SETTLE)
    expect(shown.all()).toEqual({})
    vi.advanceTimersByTime(SETTLE)
    expect(agentPhase(shown.all().p)).toBe('attention')
  })

  it('publishes nothing after dispose', () => {
    const t = setup()
    t.set('p', ready)
    t.shown.dispose()
    vi.advanceTimersByTime(SETTLE)
    expect(t.changes).toEqual([])
    expect(vi.getTimerCount()).toBe(0)
  })

  it('passes changes to a panel that already waits at once', () => {
    const t = setup()
    t.set('p', ready)
    vi.advanceTimersByTime(SETTLE)
    t.set('p', { ...ready, label: 'Other' })
    expect(t.shown.all().p?.label).toBe('Other')
    t.set('p', asks)
    expect(t.phase('p')).toBe('blocked')
  })

  it('shows exits and removals at once, and drops a held wait', () => {
    const t = setup()
    t.set('p', { status: 'running' })
    t.set('p', ready)
    t.set('p', null)
    expect(t.shown.all().p).toBeUndefined()
    vi.advanceTimersByTime(SETTLE)
    expect(t.shown.all().p).toBeUndefined()
    t.set('q', { status: 'finished', present: false })
    expect(t.phase('q')).toBe('finished')
  })
})
