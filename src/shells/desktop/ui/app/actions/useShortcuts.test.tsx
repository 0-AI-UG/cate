import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { createMemoryDeviceStore } from '@kernel/state/contract'
import { declareActions } from '@kernel/interaction'
import { storedShortcut } from '@kernel/interaction/contract'
import { canRunAction, onPanelShortcut, registerActions, registerPanelDefinitions } from '@client/host'
import type { AnyPanelDefinition } from '@panels/framework/contract'
import type { PanelRecord } from '@workspace/document/contract'
import { dispatchAction, shouldRunShortcut, handleShortcutKey, registerKeyHandler, type KeyContext } from './useShortcuts'
import { MAIN_WINDOW } from '@workspace/document/contract'
import { add, attachTestWorkspace, buildDocument } from '../../../../../test/clientWorkspace'
import { BUILTIN_ACTIONS, registerBuiltinActions } from './builtin'
import { CANVAS_ACTIONS } from './canvas'
import { runWindowAction } from './run'
import { useUIStore } from '../state/uiStore'
import { createUiStateStore, normalizeUiState, UI_STATE_DOCUMENT } from '../../kernel/state'
import { ActionKeys, setShortcutRecording, useDialogLayer } from '../../kernel/interaction'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true
// A Mac keyboard: `command` bindings are Cmd.
Object.defineProperty(navigator, 'platform', { value: 'MacIntel', configurable: true })

declareActions(BUILTIN_ACTIONS)
declareActions(CANVAS_ACTIONS)
registerPanelDefinitions([
  { type: 'terminal', label: 'Terminal', icon: 'terminal', requires: [], ownsKeyboard: true } as unknown as AnyPanelDefinition,
  { type: 'browser', label: 'Browser', icon: 'globe', requires: [], claimsShortcuts: ['zoomIn'] } as unknown as AnyPanelDefinition,
])

const ctx = (over: Partial<KeyContext> = {}): KeyContext => ({
  focusedPanel: null,
  keyboardOwned: false,
  textSurface: false,
  overlayOpen: false,
  ...over,
})
const panel = (type: string) => ({ id: 'p', type, title: '', fields: {} }) as PanelRecord
const stops: (() => void)[] = []
afterEach(() => { for (const stop of stops.splice(0)) stop() })

describe('shouldRunShortcut', () => {
  it('lets text surfaces keep undo and text deletion', () => {
    expect(shouldRunShortcut('undo', { repeat: false }, ctx({ textSurface: true }))).toBe(false)
    expect(shouldRunShortcut('undo', { repeat: false }, ctx())).toBe(true)
  })

  it('keeps undo for the canvas when a shell owns the keyboard, but gives the shell Cmd+Backspace', () => {
    const shell = ctx({ textSurface: true, keyboardOwned: true, focusedPanel: panel('terminal') })
    expect(shouldRunShortcut('undo', { repeat: false }, shell)).toBe(true)
    expect(shouldRunShortcut('deleteNode', { repeat: false }, shell)).toBe(false)
  })

  it('ignores held chords and lets an open overlay own the arrows', () => {
    expect(shouldRunShortcut('toggleTool', { repeat: true }, ctx())).toBe(false)
    expect(shouldRunShortcut('navigateUp', { repeat: false }, ctx({ overlayOpen: true }))).toBe(false)
    expect(shouldRunShortcut('closePanel', { repeat: true }, ctx())).toBe(false)
    expect(shouldRunShortcut('deleteNode', { repeat: true }, ctx())).toBe(false)
  })

  it('gives Cmd+arrows and Ctrl+Space to text fields and shells', () => {
    const shell = ctx({ keyboardOwned: true, focusedPanel: panel('terminal') })
    for (const action of ['navigateLeft', 'toggleTool']) {
      expect(shouldRunShortcut(action, { repeat: false }, ctx({ textSurface: true }))).toBe(false)
      expect(shouldRunShortcut(action, { repeat: false }, shell)).toBe(false)
      expect(shouldRunShortcut(action, { repeat: false }, ctx())).toBe(true)
    }
    for (const action of ['autoLayout', 'openRepository', 'openFolder']) {
      expect(shouldRunShortcut(action, { repeat: false }, ctx({ textSurface: true }))).toBe(false)
    }
  })
})

describe('dispatchAction: one rule for keys, page keys and menu picks', () => {
  const browser = ctx({ focusedPanel: panel('browser') })
  const withWorkspace = (body: () => void) => {
    const previous = useUIStore.getState().selectedWorkspaceId
    useUIStore.setState({ selectedWorkspaceId: 'ws' })
    try { body() } finally { useUIStore.setState({ selectedWorkspaceId: previous }) }
  }

  it('hands an action the focused panel claims to its view, from a key, a page or the menu', () => {
    const run = vi.fn()
    const view = vi.fn(() => true)
    stops.push(registerActions({ 'test.claimed': { title: 'Claimed', key: storedShortcut('j', { command: true }) } }, { 'test.claimed': { run } }))
    registerPanelDefinitions([{ type: 'claimer', label: 'Claimer', icon: 'globe', requires: [], claimsShortcuts: ['test.claimed'] } as unknown as AnyPanelDefinition])
    stops.push(onPanelShortcut(view))
    withWorkspace(() => {
      const claimer = ctx({ focusedPanel: panel('claimer') })
      expect(dispatchAction('test.claimed', { kind: 'menu' }, claimer)).toBe(true)
      expect(dispatchAction('test.claimed', { kind: 'guestKey', repeat: false }, claimer)).toBe(true)
      expect(dispatchAction('test.claimed', { kind: 'key', repeat: false }, claimer)).toBe(true)
      expect(view).toHaveBeenCalledTimes(3)
      expect(view).toHaveBeenCalledWith('ws', 'p', 'test.claimed')
      expect(run).not.toHaveBeenCalled()
    })
  })

  it('a claimed key the view does not take goes on to the view; a menu pick runs the action', () => {
    const run = vi.fn()
    stops.push(registerActions({ 'test.unhandled': { title: 'Unhandled' } }, { 'test.unhandled': { run } }))
    registerPanelDefinitions([{ type: 'claimer2', label: 'Claimer', icon: 'globe', requires: [], claimsShortcuts: ['test.unhandled'] } as unknown as AnyPanelDefinition])
    withWorkspace(() => {
      const claimer = ctx({ focusedPanel: panel('claimer2') })
      expect(dispatchAction('test.unhandled', { kind: 'key', repeat: false }, claimer)).toBe(false)
      expect(run).not.toHaveBeenCalled()
      expect(dispatchAction('test.unhandled', { kind: 'menu' }, claimer)).toBe(true)
      expect(run).toHaveBeenCalledOnce()
    })
  })

  it('applies key policies to page keys (a page counts as typing), not to menu picks', () => {
    const run = vi.fn()
    stops.push(registerActions({
      'test.held': { title: 'Held', keys: { noRepeat: true, fromGuests: true } },
      'test.typing': { title: 'Typing', keys: { yieldToText: true } },
    }, { 'test.held': { run }, 'test.typing': { run } }))
    expect(dispatchAction('test.held', { kind: 'guestKey', repeat: true }, ctx())).toBe(false)
    expect(dispatchAction('test.typing', { kind: 'guestKey', repeat: false }, ctx())).toBe(false)
    expect(run).not.toHaveBeenCalled()
    expect(dispatchAction('test.held', { kind: 'guestKey', repeat: false }, ctx())).toBe(true)
    expect(dispatchAction('test.typing', { kind: 'menu' }, ctx({ textSurface: true }))).toBe(true)
    expect(run).toHaveBeenCalledTimes(2)
  })

  it('runs nothing under a modal dialog, from the menu either', () => {
    const run = vi.fn()
    stops.push(registerActions({ 'test.menuModal': { title: 'Menu' } }, { 'test.menuModal': { run } }))
    function Layer() { useDialogLayer(undefined, true, { modal: true }); return null }
    const host = document.createElement('div')
    const root = createRoot(host)
    act(() => root.render(<Layer />))
    expect(dispatchAction('test.menuModal', { kind: 'menu' }, browser)).toBe(false)
    act(() => root.unmount())
    expect(dispatchAction('test.menuModal', { kind: 'menu' }, browser)).toBe(true)
    expect(run).toHaveBeenCalledOnce()
  })
})

describe('keyboard dispatch', () => {
  it('Cmd+Z takes the last change back and Cmd+Shift+Z makes it again', () => {
    stops.push(registerBuiltinActions())
    const ws = attachTestWorkspace('undo-ws', buildDocument([add('t1', { to: 'window', windowId: MAIN_WINDOW })]))
    const previous = useUIStore.getState().selectedWorkspaceId
    useUIStore.setState({ selectedWorkspaceId: 'undo-ws' })
    const press = (shiftKey = false) => handleShortcutKey(new KeyboardEvent('keydown', { key: 'z', metaKey: true, shiftKey, cancelable: true }))
    try {
      ws.document.propose({ kind: 'updatePanel', id: 't1', patch: { title: 'Server' } })
      press()
      expect(ws.document.getSnapshot().panels.t1.title).toBe('t1')
      press(true)
      expect(ws.document.getSnapshot().panels.t1.title).toBe('Server')
    } finally {
      useUIStore.setState({ selectedWorkspaceId: previous })
      ws.detach()
    }
  })

  it('runs the bound action and stops the event', () => {
    const run = vi.fn()
    stops.push(registerActions({ 'test.run': { title: 'Run', key: storedShortcut('j', { command: true }) } }, { 'test.run': { run } }))
    const event = new KeyboardEvent('keydown', { key: 'j', metaKey: true, cancelable: true })
    handleShortcutKey(event)
    expect(run).toHaveBeenCalledTimes(1)
    expect(event.defaultPrevented).toBe(true)
  })

  it('matches Cmd on a Mac keyboard, not Ctrl', () => {
    const run = vi.fn()
    stops.push(registerActions({ 'test.mac': { title: 'Mac', key: storedShortcut('j', { command: true }) } }, { 'test.mac': { run } }))
    const ctrl = new KeyboardEvent('keydown', { key: 'j', ctrlKey: true, cancelable: true })
    handleShortcutKey(ctrl)
    expect(run).not.toHaveBeenCalled()
    expect(ctrl.defaultPrevented).toBe(false)
  })

  it('leaves a yielded key to what has focus (no preventDefault)', () => {
    const run = vi.fn()
    stops.push(registerActions({ 'test.yield': { title: 'Yield', key: storedShortcut('y', { command: true }), keys: { yieldToText: true } } }, { 'test.yield': { run } }))
    const input = document.createElement('input')
    document.body.appendChild(input)
    try {
      input.focus()
      const event = new KeyboardEvent('keydown', { key: 'y', code: 'KeyY', metaKey: true, cancelable: true })
      handleShortcutKey(event)
      expect(run).not.toHaveBeenCalled()
      expect(event.defaultPrevented).toBe(false)
    } finally {
      input.remove()
    }
  })

  it('runs nothing while a shortcut recorder listens', () => {
    const run = vi.fn()
    const handler = vi.fn(() => true)
    stops.push(registerActions({ 'test.rec': { title: 'Rec', key: storedShortcut('j', { command: true }) } }, { 'test.rec': { run } }))
    stops.push(registerKeyHandler(handler))
    setShortcutRecording(true)
    try {
      const event = new KeyboardEvent('keydown', { key: 'j', metaKey: true, cancelable: true })
      handleShortcutKey(event)
      expect(run).not.toHaveBeenCalled()
      expect(handler).not.toHaveBeenCalled()
      expect(event.defaultPrevented).toBe(false)
    } finally {
      setShortcutRecording(false)
    }
  })

  it('leaves unbound keys alone and lets key handlers go first', () => {
    const handler = vi.fn(() => true)
    stops.push(registerKeyHandler(handler))
    const event = new KeyboardEvent('keydown', { key: ' ', cancelable: true })
    handleShortcutKey(event)
    expect(handler).toHaveBeenCalled()
    expect(event.defaultPrevented).toBe(true)
  })

  it('runs no action under a modal dialog, but still under a non-modal layer (a menu)', () => {
    const run = vi.fn()
    stops.push(registerActions({ 'test.modal': { title: 'Modal', key: storedShortcut('j', { command: true }) } }, { 'test.modal': { run } }))
    function Layer({ modal }: { modal: boolean }) { useDialogLayer(undefined, true, { modal }); return null }
    const host = document.createElement('div')
    const root = createRoot(host)
    const press = () => handleShortcutKey(new KeyboardEvent('keydown', { key: 'j', metaKey: true, cancelable: true }))
    act(() => root.render(<Layer modal />))
    press()
    expect(run).not.toHaveBeenCalled()
    act(() => root.render(<Layer modal={false} />))
    press()
    expect(run).toHaveBeenCalledOnce()
    act(() => root.unmount())
  })

  it('under a modal dialog, an action key presses the dialog\'s row that shows it, even from a text field', () => {
    const run = vi.fn()
    const row = vi.fn()
    stops.push(registerActions({ 'test.open': { title: 'Open', key: storedShortcut('9', { command: true, shift: true }), keys: { yieldToText: true } } }, { 'test.open': { run } }))
    function Dialog() {
      useDialogLayer(undefined, true, { modal: true })
      return <div role="dialog" aria-modal="true"><input aria-label="Search" /><button type="button" onClick={row}>Open…<ActionKeys action="test.open" /></button></div>
    }
    const host = document.createElement('div')
    document.body.appendChild(host)
    const root = createRoot(host)
    act(() => root.render(<Dialog />))
    host.querySelector('input')!.focus()
    const event = new KeyboardEvent('keydown', { key: '9', metaKey: true, shiftKey: true, cancelable: true })
    handleShortcutKey(event)
    expect(row).toHaveBeenCalledOnce()
    expect(run).not.toHaveBeenCalled()
    expect(event.defaultPrevented).toBe(true)
    act(() => root.unmount())
    host.remove()
  })

  it('does not run an action whose features the client lacks', () => {
    const run = vi.fn()
    stops.push(registerActions({ 'test.canvas': { title: 'Canvas' } }, { 'test.canvas': { run, requires: ['canvas'] } }))
    expect(canRunAction('test.canvas', { workspaceId: null })).toBe(false)
    expect(runWindowAction('test.canvas')).toBe(false)
    expect(run).not.toHaveBeenCalled()
  })
})

describe('ui state', () => {
  it('normalizes a hand-edited file and persists edits to the device', async () => {
    expect(normalizeUiState({ minimapButtonCorner: 'middle', telemetryNoticeAcknowledgedVersion: -1, onboardingCompleted: 'yes', sidebarSectionsCollapsed: ['attention', 3], usageMetric: 'spend', usageWindowDays: 14 }))
      .toEqual({ minimapButtonCorner: 'bottom-right', telemetryNoticeAcknowledgedVersion: 0, onboardingCompleted: false, sidebarTreeCollapsed: [], sidebarSectionsCollapsed: ['attention'], whatsNewSeenVersion: '', usageMetric: 'cost', usageWindowDays: 30 })
    const device = createMemoryDeviceStore({ [UI_STATE_DOCUMENT]: { onboardingCompleted: true } })
    const store = createUiStateStore(device)
    expect(store.getSnapshot().loaded).toBe(false)
    await store.load()
    expect(store.getSnapshot()).toMatchObject({ loaded: true, onboardingCompleted: true })
    expect(store.getSnapshot().sidebarSectionsCollapsed).toEqual([])
    store.set('minimapButtonCorner', 'top-left')
    store.set('sidebarSectionsCollapsed', ['background'])
    await Promise.resolve()
    expect(await device.get(UI_STATE_DOCUMENT)).toEqual({ minimapButtonCorner: 'top-left', telemetryNoticeAcknowledgedVersion: 0, onboardingCompleted: true, sidebarTreeCollapsed: [], sidebarSectionsCollapsed: ['background'], whatsNewSeenVersion: '', usageMetric: 'cost', usageWindowDays: 30 })
    device.change(UI_STATE_DOCUMENT, { onboardingCompleted: false })
    expect(store.getSnapshot().onboardingCompleted).toBe(false)
  })
})
