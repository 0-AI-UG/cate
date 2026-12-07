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
import { AgentStatusLine } from './AgentStatusLine'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const term: PanelRecord = { id: 'term', type: 'terminal', title: 'Terminal', fields: {} }
const docs: PanelRecord = { id: 'docs', type: 'browser', title: 'Docs', fields: {} }
const agent: PanelAgentState = { panelId: 'term', agentId: 'claude-code', agentName: 'Claude Code', label: 'Claude Code', contextPolicy: 'supported', status: 'running', present: true, canReceivePrompt: false, session: null, contextPending: true }

const panels = fakeStream<ChannelEvent<AgentPanelStates, AgentPanelStatesChange>>()
const openChanges = vi.fn(async () => true)
const openSettings = vi.fn()
const pasteReference = vi.fn()
const showContextMenu = vi.fn(async (_items: unknown[]): Promise<string | null> => null)
let cleanup: (() => void)[] = []
let host: HTMLDivElement
let root: Root

beforeEach(() => {
  openChanges.mockClear(); openSettings.mockClear(); pasteReference.mockClear(); showContextMenu.mockReset()
  installClientUi({ openSettings, showContextMenu, showError: vi.fn() } as never)
  const relations = testRelationHost({ definitions: [...PANEL_DEFINITIONS] })
  installRelationUiPort({ pasteReference, useContextTransport: useAgentContextTransport })
  cleanup = [
    setRuntimeResolver((id) => (id === 'ws' ? ({ agents: { panels: () => panels.sub } } as never) : null)),
    setAgentChangesOpener(openChanges),
    relations.uninstall,
    () => installRelationUiPort(null),
    openTestDocument('ws', { ...createDocument(), panels: { term, docs }, windows: { [MAIN_WINDOW]: { id: MAIN_WINDOW, kind: 'main', dock: { kind: 'stack', id: 'main', panels: ['term', 'docs'] } } } }),
  ]
  host = document.createElement('div')
  document.body.append(host)
  root = createRoot(host)
  act(() => root.render(<div data-view><AgentStatusLine workspaceId="ws" panel={term} /></div>))
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  for (const stop of cleanup.reverse()) stop()
})

const emit = (state: PanelAgentState | null, rev = 1) => act(() => panels.emit({ kind: 'snapshot', rev, snapshot: state ? { term: state } : {} }))
const line = () => host.querySelector<HTMLElement>('[data-agent-status-line]')
const button = (label: string) => host.querySelector<HTMLButtonElement>(`[aria-label="${label}"]`)
const buttonWith = (text: string) => [...host.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent?.includes(text))
const connect = () => act(() => { documentStore().propose({ kind: 'addRelation', relation: { id: 'r', fromPanelId: 'term', toPanelId: 'docs' } }) })
const documentStore = () => documentStoreFor('ws')!

it('shows nothing while the agent has nothing to show, and never names the agent', () => {
  emit(agent)
  expect(line()).toBeNull()
  emit({ ...agent, changedLines: { additions: 1, deletions: 0 } }, 2)
  expect(line()!.textContent).not.toContain('Claude Code')
})

it('warns while hooks are off and opens the agent settings on click', () => {
  emit({ ...agent, hooksMissing: true })
  act(() => buttonWith('Cate integration off')!.click())
  expect(openSettings).toHaveBeenCalledWith('agents')
})

it('shows the changed lines and opens the agent changes on click', async () => {
  emit({ ...agent, changedLines: { additions: 42, deletions: 7 } })
  expect(button('Open agent changes')!.textContent).toContain('+42')
  expect(button('Open agent changes')!.textContent).toContain('−7')
  await act(async () => { button('Open agent changes')!.click() })
  expect(openChanges).toHaveBeenCalledWith({ workspaceId: 'ws', panelId: 'term' })
})

it('draws each connected panel and pastes its reference on click', () => {
  emit(agent)
  connect()
  expect(button('Insert reference to Docs')!.textContent).toBe('Docs')
  act(() => button('Insert reference to Docs')!.click())
  expect(pasteReference).toHaveBeenCalledWith('ws', 'term', '"Docs" (browser, panel docs) ')
})

it('says when context goes and expands in place to set the mode', () => {
  emit(agent)
  connect()
  act(() => button('Connected context: Next message')!.click())
  const radios = [...host.querySelectorAll<HTMLButtonElement>('[role=radio]')]
  expect(radios.map((radio) => radio.textContent)).toEqual(['Auto', 'Next', 'Always', 'Off'])
  expect(radios[0].getAttribute('aria-checked')).toBe('true')
  act(() => radios[3].click())
  expect(documentStore().getSnapshot().panels.term.fields.relationContextMode).toBe('off')
  expect(host.querySelector('[role=radiogroup]')).toBeNull()
})

it('folds the modes back on Escape or a press elsewhere', () => {
  emit(agent)
  connect()
  act(() => button('Connected context: Next message')!.click())
  act(() => { document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })) })
  expect(host.querySelector('[role=radiogroup]')).toBeNull()
  act(() => button('Connected context: Next message')!.click())
  act(() => { document.body.dispatchEvent(new MouseEvent('mousedown', { bubbles: true })) })
  expect(host.querySelector('[role=radiogroup]')).toBeNull()
})

it('disconnects a connected panel from its menu', async () => {
  emit(agent)
  connect()
  showContextMenu.mockResolvedValueOnce('disconnect')
  await act(async () => { button('Insert reference to Docs')!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true })) })
  expect(Object.keys(documentStore().getSnapshot().relations)).toEqual([])
  expect(line()).toBeNull()
})
