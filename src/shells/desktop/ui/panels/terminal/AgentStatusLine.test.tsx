import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { installClientUi } from '@kernel/interaction'
import { setRuntimeResolver } from '@kernel/rpc/client'
import type { ChannelEvent } from '@kernel/rpc/contract'
import type { AgentPanelStates, AgentPanelStatesChange, PanelAgentState } from '@services/agents/contract'
import { fakeStream } from '@services/agents/client/testing'
import { MAIN_WINDOW, createDocument, type PanelRecord } from '@workspace/document/contract'
import { documentStoreFor } from '@client/document'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { installRelationUiPort } from '../../workspace/relations'
import { useAgentContextTransport, setAgentChangesOpener } from '../../services/agents'
import { openTestDocument, testRelationHost } from '../../client/layout/canvas/testing'
import { createUiStateStore, installUiState, uiState } from '../../kernel/state'
import { AgentOverlay } from './AgentStatusLine'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const term: PanelRecord = { id: 'term', type: 'terminal', title: 'Terminal', fields: {} }
const docs: PanelRecord = { id: 'docs', type: 'browser', title: 'Docs', fields: {} }
const agent: PanelAgentState = { panelId: 'term', agentId: 'claude-code', agentName: 'Claude Code', label: 'Claude Code', contextPolicy: 'supported', status: 'running', present: true, canReceivePrompt: false, session: null, contextPending: true }

const panels = fakeStream<ChannelEvent<AgentPanelStates, AgentPanelStatesChange>>()
const openChanges = vi.fn(async () => true)
const openSettings = vi.fn()
const pasteReference = vi.fn()
let cleanup: (() => void)[] = []
let host: HTMLDivElement
let root: Root

beforeEach(() => {
  openChanges.mockClear(); openSettings.mockClear(); pasteReference.mockClear()
  installClientUi({ openSettings } as never)
  const relations = testRelationHost({ definitions: [...PANEL_DEFINITIONS] })
  installRelationUiPort({ pasteReference, useContextTransport: useAgentContextTransport })
  installUiState(createUiStateStore({ get: async () => undefined, set: async () => {}, subscribe: () => () => {} } as never))
  cleanup = [
    setRuntimeResolver((id) => (id === 'ws' ? ({ agents: { panels: () => panels.sub } } as never) : null)),
    setAgentChangesOpener(openChanges),
    relations.uninstall,
    () => installRelationUiPort(null),
    () => installUiState(null),
    openTestDocument('ws', { ...createDocument(), panels: { term, docs }, windows: { [MAIN_WINDOW]: { id: MAIN_WINDOW, kind: 'main', dock: { kind: 'stack', id: 'main', panels: ['term', 'docs'] } } } }),
  ]
  host = document.createElement('div')
  document.body.append(host)
  root = createRoot(host)
  act(() => root.render(<div data-view><AgentOverlay workspaceId="ws" panel={term} /></div>))
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  for (const stop of cleanup.reverse()) stop()
})

const emit = (state: PanelAgentState | null, rev = 1) => act(() => panels.emit({ kind: 'snapshot', rev, snapshot: state ? { term: state } : {} }))
const pill = () => host.querySelector<HTMLButtonElement>('[aria-label^="Agent overlay"]')
const press = (target: Element, type: string, x = 0, y = 0) => target.dispatchEvent(new MouseEvent(type, { bubbles: true, button: 0, clientX: x, clientY: y }))
const click = (target: Element) => act(() => { press(target, 'pointerdown'); window.dispatchEvent(new MouseEvent('pointerup', { clientX: 0, clientY: 0 })) })
const connect = () => act(() => { documentStore().propose({ kind: 'addRelation', relation: { id: 'r', fromPanelId: 'term', toPanelId: 'docs' } }) })
const documentStore = () => documentStoreFor('ws')!

it('shows nothing until the agent has something to say', () => {
  emit(agent)
  expect(pill()).toBeNull()
})

it('warns while hooks are off and opens the agent settings from the details', () => {
  emit({ ...agent, hooksMissing: true })
  expect(pill()!.getAttribute('aria-label')).toBe('Agent overlay: Hooks off')
  click(pill()!)
  const warning = [...host.querySelectorAll('button')].find((button) => button.textContent?.includes('Hooks off'))!
  act(() => warning.click())
  expect(openSettings).toHaveBeenCalledWith('agents')
})

it('shows the changed lines and opens the agent changes', async () => {
  emit({ ...agent, changedLines: { additions: 42, deletions: 7 } })
  expect(pill()!.textContent).toContain('+42')
  expect(pill()!.textContent).toContain('−7')
  click(pill()!)
  await act(async () => { host.querySelector<HTMLButtonElement>('[aria-label="Open agent changes"]')!.click() })
  expect(openChanges).toHaveBeenCalledWith({ workspaceId: 'ws', panelId: 'term' })
})

it('counts connected panels, says when context goes next, inserts references and sets the mode', () => {
  emit(agent)
  connect()
  expect(pill()!.getAttribute('aria-label')).toBe('Agent overlay: 1 connected panel, auto · next')
  click(pill()!)
  act(() => host.querySelector<HTMLButtonElement>('[aria-label="Insert reference to Docs"]')!.click())
  expect(pasteReference).toHaveBeenCalledWith('ws', 'term', '"Docs" (browser, panel docs) ')
  const off = [...host.querySelectorAll<HTMLButtonElement>('[role=radio]')].find((button) => button.textContent === 'Off')!
  act(() => off.click())
  expect(documentStore().getSnapshot().panels.term.fields.relationContextMode).toBe('off')
})

it('opens on click only, and closes on a press elsewhere or Escape', () => {
  emit({ ...agent, hooksMissing: true })
  act(() => { pill()!.dispatchEvent(new MouseEvent('pointerover', { bubbles: true })); pill()!.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })) })
  expect(pill()!.getAttribute('aria-expanded')).toBe('false')
  click(pill()!)
  expect(host.querySelector('[role=dialog]')).not.toBeNull()
  act(() => { document.body.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true })) })
  expect(host.querySelector('[role=dialog]')).toBeNull()
  click(pill()!)
  act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })) })
  expect(host.querySelector('[role=dialog]')).toBeNull()
})

it('draws connected panels with the shared title and disconnects one', () => {
  emit(agent)
  connect()
  click(pill()!)
  expect(host.querySelector('[aria-label="Insert reference to Docs"]')!.textContent).toBe('Docs')
  act(() => host.querySelector<HTMLButtonElement>('[aria-label="Disconnect Docs"]')!.click())
  expect(Object.keys(documentStore().getSnapshot().relations)).toEqual([])
  expect(pill()).toBeNull()
})

it('lands in the corner it is dragged to', () => {
  emit({ ...agent, hooksMissing: true })
  const view = host.querySelector<HTMLElement>('[data-view]')!
  view.getBoundingClientRect = () => ({ left: 0, top: 0, width: 400, height: 300, right: 400, bottom: 300, x: 0, y: 0, toJSON: () => ({}) })
  act(() => {
    press(pill()!, 'pointerdown', 380, 10)
    window.dispatchEvent(new MouseEvent('pointermove', { clientX: 60, clientY: 250 }))
  })
  expect(host.querySelector<HTMLElement>('[data-agent-overlay]')!.style.left).toBe('15%')
  act(() => { window.dispatchEvent(new MouseEvent('pointerup', { clientX: 60, clientY: 250 })) })
  expect(uiState()!.getSnapshot().agentOverlayCorner).toBe('bottom-left')
  expect(host.querySelector<HTMLElement>('[data-agent-overlay]')!.style.bottom).toBe('8px')
  expect(pill()!.getAttribute('aria-expanded')).toBe('false')
})

it('fades and lets clicks through while the user types in the view', () => {
  vi.useFakeTimers()
  try {
    emit({ ...agent, hooksMissing: true })
    const overlay = () => host.querySelector<HTMLElement>('[data-agent-overlay]')!
    act(() => { host.querySelector('[data-view]')!.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', bubbles: true })) })
    expect(overlay().style.opacity).toBe('0.3')
    expect(overlay().style.pointerEvents).toBe('none')
    act(() => { vi.advanceTimersByTime(1300) })
    expect(overlay().style.opacity).toBe('1')
  } finally {
    vi.useRealTimers()
  }
})
