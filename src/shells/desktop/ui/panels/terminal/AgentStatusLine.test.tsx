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
import { ContextMenuHost } from '../../kernel/interaction'
import { AgentStatusLine } from './AgentStatusLine'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const term: PanelRecord = { id: 'term', type: 'terminal', title: 'Terminal', fields: {} }
const docs: PanelRecord = { id: 'docs', type: 'browser', title: 'Docs', fields: {} }
const agent: PanelAgentState = { panelId: 'term', agentId: 'claude-code', agentName: 'Claude Code', label: 'Claude Code', status: 'running', present: true, canReceivePrompt: false, session: null, contextPending: true }

const panels = fakeStream<ChannelEvent<AgentPanelStates, AgentPanelStatesChange>>()
const openChanges = vi.fn(async () => true)
const openSettings = vi.fn()
const pasteReference = vi.fn()
const previewContext = vi.fn(async () => null)
const showContextMenu = vi.fn(async (_items: unknown[]): Promise<string | null> => null)
let cleanup: (() => void)[] = []
let host: HTMLDivElement
let root: Root

beforeEach(() => {
  openChanges.mockClear(); openSettings.mockClear(); pasteReference.mockClear(); previewContext.mockClear(); showContextMenu.mockReset()
  installClientUi({ openSettings, showContextMenu, showError: vi.fn() } as never)
  const relations = testRelationHost({ definitions: [...PANEL_DEFINITIONS] })
  installRelationUiPort({ pasteReference, previewContext, useContextTransport: useAgentContextTransport })
  cleanup = [
    setRuntimeResolver((id) => (id === 'ws' ? ({ agents: { panels: () => panels.sub } } as never) : null)),
    setAgentChangesOpener(openChanges),
    relations.uninstall,
    () => installRelationUiPort(null),
    openTestDocument('ws', { ...createDocument(), panels: { term, docs }, windows: { [MAIN_WINDOW]: { id: MAIN_WINDOW, kind: 'main', panels: ['term', 'docs'] } } }),
  ]
  host = document.createElement('div')
  document.body.append(host)
  root = createRoot(host)
  act(() => root.render(<><div data-view><AgentStatusLine workspaceId="ws" panel={term} /></div><ContextMenuHost /></>))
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
const connect = () => act(() => { documentStore().propose({ kind: 'addRelation', relation: { id: 'r', from: { kind: 'panel', id: 'docs' }, to: { kind: 'panel', id: 'term' } } }) })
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

it('scrolls the connected panels sideways with a plain mouse wheel', () => {
  emit(agent)
  connect()
  const strip = host.querySelector<HTMLElement>('[data-panel-references]')!
  act(() => { strip.dispatchEvent(new WheelEvent('wheel', { deltaY: 40, bubbles: true })) })
  expect(strip.scrollLeft).toBe(40)
})

const menuRows = () => [...document.querySelectorAll<HTMLButtonElement>('[data-context-menu] [role=menuitemcheckbox]')]
const rightClick = (element: Element) => act(async () => { element.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })) })

it('previews the context on a click', async () => {
  emit(agent)
  connect()
  await act(async () => { button('Connected context: Next message')!.click() })
  expect(previewContext).toHaveBeenCalledWith('ws', 'term')
  expect(menuRows()).toEqual([])
})

it('picks when context goes from the menu a right click opens', async () => {
  emit(agent)
  connect()
  await rightClick(button('Connected context: Next message')!)
  expect(menuRows().map((row) => [row.textContent?.replace(/\d$/, ''), row.getAttribute('aria-checked')]))
    .toEqual([['Auto', 'true'], ['Next', 'false'], ['Always', 'false'], ['Off', 'false']])
  await act(async () => { menuRows()[3].click() })
  expect(documentStore().getSnapshot().panels.term.fields.relationContextMode).toBe('off')
  expect(menuRows()).toEqual([])
})

it('keeps the mode when the menu is dismissed', async () => {
  emit(agent)
  connect()
  await rightClick(button('Connected context: Next message')!)
  await act(async () => { document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })) })
  expect(menuRows()).toEqual([])
  expect(documentStore().getSnapshot().panels.term.fields.relationContextMode).toBeUndefined()
})

it('offers a preview button while no agent runs to show the context control', () => {
  connect()
  expect(button('Connected context: Next message')).toBeNull()
  expect(button('Preview context')).not.toBeNull()
  emit(agent)
  expect(button('Preview context')).toBeNull()
  expect(button('Connected context: Next message')).not.toBeNull()
})

it('disconnects a connected panel from its menu', async () => {
  emit(agent)
  connect()
  showContextMenu.mockResolvedValueOnce('disconnect')
  await act(async () => { button('Insert reference to Docs')!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true })) })
  expect(Object.keys(documentStore().getSnapshot().relations)).toEqual([])
  expect(line()).toBeNull()
})

it('shows a connected note, and after an arrow the panels its context flows to', async () => {
  emit(agent)
  const R = { origin: { x: 0, y: 0 }, size: { width: 10, height: 10 } }
  act(() => {
    documentStore().propose({ kind: 'batch', changes: [
      { kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'Canvas', canvasId: 'c', fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } },
      { kind: 'addNote', canvasId: 'c', note: { id: 'n', text: 'Use pnpm\nnot npm', rect: R } },
      { kind: 'addRelation', relation: { id: 'n-term', from: { kind: 'note', id: 'n' }, to: { kind: 'panel', id: 'term' } } },
    ] })
  })
  expect(button('Insert note Use pnpm')!.textContent).toBe('Use pnpm')
  expect(button('Connected context: Next message')).not.toBeNull()
  expect(host.querySelector('[aria-label="Flows to"]')).toBeNull()
  act(() => {
    documentStore().propose({ kind: 'addPanel', record: { id: 'worker', type: 'terminal', title: 'Worker', fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } })
    documentStore().propose({ kind: 'addRelation', relation: { id: 'term-worker', from: { kind: 'panel', id: 'term' }, to: { kind: 'panel', id: 'worker' } } })
  })
  expect(host.querySelector('[aria-label="Flows to"]')).not.toBeNull()
  expect(button('Insert reference to Worker')).not.toBeNull()
})

it('offers no Disconnect for a panel that comes through an area', async () => {
  emit(agent)
  const R = { origin: { x: 0, y: 0 }, size: { width: 10, height: 10 } }
  const port = { kind: 'area' as const, id: 'ar', port: 'in' as const }
  act(() => {
    documentStore().propose({ kind: 'batch', changes: [
      { kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'Canvas', canvasId: 'c', fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } },
      { kind: 'addArea', canvasId: 'c', area: { id: 'ar', title: '', rect: R } },
      { kind: 'addRelation', relation: { id: 'in', from: { kind: 'panel', id: 'docs' }, to: port } },
      { kind: 'addRelation', relation: { id: 'on', from: port, to: { kind: 'panel', id: 'term' } } },
    ] })
  })
  const labels = async () => {
    await rightClick(button('Insert reference to Docs')!)
    return (showContextMenu.mock.lastCall![0] as { label?: string }[]).flatMap(({ label }) => label ?? [])
  }
  expect(await labels()).toEqual(['Insert reference', 'Reveal panel'])
  connect()
  expect(await labels()).toEqual(['Insert reference', 'Reveal panel', 'Disconnect'])
})

it('shows a connected skill and inserts a reference to it', () => {
  emit(agent)
  const R = { origin: { x: 0, y: 0 }, size: { width: 10, height: 10 } }
  act(() => {
    documentStore().propose({ kind: 'batch', changes: [
      { kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'Canvas', canvasId: 'c', fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } },
      { kind: 'addSkill', canvasId: 'c', skill: { id: 's', names: ['pdf'], rect: R } },
      { kind: 'addRelation', relation: { id: 'line', from: { kind: 'skill', id: 's' }, to: { kind: 'panel', id: 'term' } } },
    ] })
  })
  const chip = button('Insert reference to skill pdf')!
  expect(chip.textContent).toBe('pdf')
  act(() => chip.click())
  expect(pasteReference).toHaveBeenCalledWith('ws', 'term', 'the skill "pdf" (.cate/skills/pdf/SKILL.md) ')
})

it('says that disconnecting a skill of a list takes the whole list', async () => {
  emit(agent)
  const R = { origin: { x: 0, y: 0 }, size: { width: 10, height: 10 } }
  act(() => {
    documentStore().propose({ kind: 'batch', changes: [
      { kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'Canvas', canvasId: 'c', fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } },
      { kind: 'addSkill', canvasId: 'c', skill: { id: 's', names: ['pdf', 'docx'], rect: R } },
      { kind: 'addRelation', relation: { id: 'line', from: { kind: 'skill', id: 's' }, to: { kind: 'panel', id: 'term' } } },
    ] })
  })
  await rightClick(button('Insert reference to skill docx')!)
  expect(showContextMenu.mock.lastCall![0]).toContainEqual({ id: 'disconnect', label: 'Disconnect the Whole List' })
})
