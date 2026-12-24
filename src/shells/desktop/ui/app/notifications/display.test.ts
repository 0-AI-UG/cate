import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createClientStateStore, setClientAttentive, type ClientStateStore } from '@client/document'
import { installMockClientUi } from '../../../../../test/clientUi'
import { applyOp, createDocument, MAIN_WINDOW, type WorkspaceDocument } from '@workspace/document/contract'
import { createNotificationDisplay, runNotificationAction } from './display'
import type { NotificationEvent } from '@workspace/notifications/contract'

const reader = (read: () => { notificationsEnabled: boolean; notifyOnlyWhenUnfocused: boolean }) => ({ get: <K extends 'notificationsEnabled' | 'notifyOnlyWhenUnfocused'>(key: K) => read()[key] })

const h = vi.hoisted(() => ({
  doc: null as WorkspaceDocument | null,
  state: null as ClientStateStore | null,
}))

vi.mock('@client/document', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@client/document')>()
  return {
    ...actual,
    documentStoreFor: (id: string) => (id === 'ws' && h.doc ? { getSnapshot: () => h.doc } : null),
    clientStateFor: (id: string) => (id === 'ws' ? h.state : null),
    // This client draws p1 in its stack s1.
    windowLayoutsFor: (id: string) => (id === 'ws' ? { stackOf: (panelId: string) => (panelId === 'p1' ? 's1' : null) } : null),
  }
})

const event: NotificationEvent = { kind: 'agent.needsInput', panelId: 'p1', title: 'Codex needs input', body: 'Codex is waiting.' }
const on = { notificationsEnabled: true, notifyOnlyWhenUnfocused: true }

beforeEach(() => {
  vi.useFakeTimers()
  const { doc } = applyOp(createDocument(), {
    kind: 'addPanel',
    record: { id: 'p1', type: 'terminal', title: 'Terminal', fields: {} },
    at: { to: 'window', windowId: MAIN_WINDOW },
  })
  h.doc = doc
  h.state = createClientStateStore()
  setClientAttentive(false)
})

afterEach(() => {
  vi.useRealTimers()
  setClientAttentive(true)
})

describe('notification display', () => {
  it('shows an OS notification with a focus action', () => {
    const ui = installMockClientUi()
    const display = createNotificationDisplay({ settings: reader(() => on) })
    display.show('ws', event)
    vi.advanceTimersByTime(1_000)
    expect(ui.notify).toHaveBeenCalledWith({
      title: 'Codex needs input',
      body: 'Codex is waiting.',
      action: { type: 'focusPanel', workspaceId: 'ws', panelId: 'p1' },
    })
  })

  it('is gated by the settings and the client focus at the time it fires', () => {
    const ui = installMockClientUi()
    let settings = on
    setClientAttentive(true)
    const display = createNotificationDisplay({ settings: reader(() => settings) })

    display.show('ws', event)
    vi.advanceTimersByTime(1_000)
    expect(ui.notify).not.toHaveBeenCalled()

    setClientAttentive(false)
    settings = { ...on, notificationsEnabled: false }
    display.show('ws', event)
    vi.advanceTimersByTime(1_000)
    expect(ui.notify).not.toHaveBeenCalled()

    settings = { notificationsEnabled: true, notifyOnlyWhenUnfocused: false }
    setClientAttentive(true)
    display.show('ws', event)
    vi.advanceTimersByTime(1_000)
    expect(ui.notify).toHaveBeenCalledTimes(1)
  })

  it('debounces per panel: a burst shows once with the latest event, a cancel drops it', () => {
    const ui = installMockClientUi()
    const display = createNotificationDisplay({ settings: reader(() => on), debounceMs: 300 })

    display.show('ws', event)
    vi.advanceTimersByTime(200)
    display.show('ws', { ...event, title: 'Codex needs permission' })
    display.show('ws', { ...event, panelId: 'p2' })
    vi.advanceTimersByTime(299)
    expect(ui.notify).toHaveBeenCalledTimes(0)
    vi.advanceTimersByTime(1)
    expect(ui.notify).toHaveBeenCalledTimes(2)
    expect(ui.notify.mock.calls.map(([n]) => n.title)).toEqual(['Codex needs permission', 'Codex needs input'])

    display.show('ws', event)
    display.cancel('ws', 'p1')
    vi.advanceTimersByTime(1_000)
    expect(ui.notify).toHaveBeenCalledTimes(2)
  })

  it('clicking a notification reveals its panel', async () => {
    expect(await runNotificationAction({ type: 'focusPanel', workspaceId: 'ws', panelId: 'p1' })).toBe(true)
    expect(h.state!.getSnapshot().focusedPanelId).toBe('p1')
    expect(h.state!.getSnapshot().activeTabs).toEqual({ s1: 'p1' })
  })

  it('an action for a panel that is gone does nothing', async () => {
    expect(await runNotificationAction({ type: 'focusPanel', workspaceId: 'ws', panelId: 'nope' })).toBe(false)
    expect(await runNotificationAction({ type: 'focusPanel', workspaceId: 'other', panelId: 'p1' })).toBe(false)
    expect(h.state!.getSnapshot().focusedPanelId).toBeNull()
  })
})
