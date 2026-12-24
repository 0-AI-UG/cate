import { describe, expect, it, vi } from 'vitest'
import type { PresenceReport } from '@workspace/document/contract'
import { createClientStateStore } from './clientState'
import { setClientAttentive } from './attention'
import { reportPresence } from './presence'

const tick = () => new Promise<void>((r) => setTimeout(r, 0))

describe('client state', () => {
  it('holds tabs, focus, selection, viewports and one-shot intents', () => {
    const state = createClientStateStore()
    const seen = vi.fn()
    state.subscribe(seen)
    state.setActiveTab('s1', 'p1')
    state.setActiveTab('s1', 'p1')
    state.focus('p1')
    state.focus('p1')
    state.setSelection('c1', { nodes: ['n1'], items: [], active: 'n1' })
    state.setViewport('c1', { x: 1, y: 2, zoom: 1.5 })
    const id = state.pushIntent({ panelId: 'p1', kind: 'reveal', data: { line: 4 } })
    state.pushIntent({ panelId: 'p2', kind: 'reveal' })
    const snapshot = state.getSnapshot()
    expect(snapshot).toMatchObject({
      activeTabs: { s1: 'p1' },
      focusedPanelId: 'p1',
      focusEpoch: 2,
      selection: { c1: { nodes: ['n1'], items: [], active: 'n1' } },
      viewports: { c1: { x: 1, y: 2, zoom: 1.5 } },
    })
    expect(state.takeIntents('p1')).toEqual([{ id, panelId: 'p1', kind: 'reveal', data: { line: 4 } }])
    expect(state.takeIntents('p1')).toEqual([])
    expect(state.getSnapshot().intents).toHaveLength(1)
    expect(seen).toHaveBeenCalledTimes(8)
  })

  it('keeps named view state per panel and skips unchanged values', () => {
    const state = createClientStateStore()
    const seen = vi.fn()
    state.subscribe(seen)
    state.setPanelView('p1', 'tab', 't2')
    state.setPanelView('p1', 'tab', 't2')
    state.setPanelView('p1', 'collapsed', ['a'])
    state.setPanelView('p2', 'tab', 't9')
    expect(state.getSnapshot().panelViews).toEqual({ p1: { tab: 't2', collapsed: ['a'] }, p2: { tab: 't9' } })
    expect(seen).toHaveBeenCalledTimes(3)
  })

  it('keeps one maximize per window; null restores', () => {
    const state = createClientStateStore()
    const seen = vi.fn()
    state.subscribe(seen)
    state.setMaximizedStack('main', 's1')
    state.setMaximizedStack('main', 's1')
    expect(state.getSnapshot().maximizedStacks).toEqual({ main: 's1' })
    state.setMaximizedStack('main', null)
    state.setMaximizedStack('main', null)
    expect(state.getSnapshot().maximizedStacks).toEqual({})
    expect(seen).toHaveBeenCalledTimes(2)
  })
})

describe('presence reporting', () => {
  it('reports view and focus once per change, and again after a reconnect', async () => {
    const state = createClientStateStore()
    const reports: PresenceReport[] = []
    let ready: ((info: { reconnect: boolean }) => void) | null = null
    const stop = reportPresence(state, {
      report: async (r) => { reports.push(r) },
      onReady: (listener) => { ready = listener; return () => {} },
    })
    await tick()
    expect(reports).toEqual([{ viewing: [], focused: null, attentive: true }])

    state.setViewing(['p1', 'p2'])
    state.focus('p1')
    await tick()
    expect(reports.slice(1)).toEqual([{ viewing: ['p1', 'p2'], focused: 'p1', attentive: true }])

    state.setActiveTab('s1', 'p2')
    await tick()
    expect(reports).toHaveLength(2)

    setClientAttentive(false)
    await tick()
    expect(reports.slice(2)).toEqual([{ viewing: ['p1', 'p2'], focused: 'p1', attentive: false }])
    setClientAttentive(true)
    await tick()
    expect(reports).toHaveLength(4)

    ready!({ reconnect: true })
    await tick()
    expect(reports).toHaveLength(5)
    stop()
    state.focus('p2')
    await tick()
    expect(reports).toHaveLength(5)
  })
})


describe('removed panel view retention', () => {
  it('bounds removed state while preserving live panels and recent undo state', () => {
    const state = createClientStateStore()
    state.setPanelView('live', 'sidebar', { visible: false })
    for (let i = 0; i < 1000; i++) state.setPanelView(`removed-${i}`, 'tree', ['src'])
    state.retainPanelViews(new Set(['live']))
    const views = state.getSnapshot().panelViews
    expect(Object.keys(views)).toHaveLength(201)
    expect(views.live.sidebar).toEqual({ visible: false })
    expect(views['removed-0']).toBeUndefined()
    expect(views['removed-999'].tree).toEqual(['src'])
    const snapshot = state.getSnapshot()
    state.retainPanelViews(new Set(['live', 'removed-999']))
    expect(state.getSnapshot()).toBe(snapshot)
    // A view cleanup can save state after the document removed its panel.
    for (let i = 1000; i < 1100; i++) state.setPanelView(`removed-${i}`, 'tree', ['src'])
    expect(Object.keys(state.getSnapshot().panelViews)).toHaveLength(202)
  })
})
