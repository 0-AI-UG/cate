import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { beforeEach, afterEach, expect, it, vi } from 'vitest'
import type { PanelAgentState } from '@services/agents/contract'
import type { PanelRecord } from '@workspace/document/contract'
import { ThreadList } from './ThreadList'
import { revealPanel, selectWorkspace } from '../navigation'
import { showAgentChanges } from '../../services/agents'
import { ContextMenuHost } from '../../kernel/interaction'
import { runPanelMenuItem } from '@client/host'
import { workspaceEntry } from '../../../../../test/fakeClientApp'
import { INITIAL_UI_STATE, useUIStore } from '../state/uiStore'

const data = vi.hoisted(() => ({
  panels: {} as Record<string, PanelRecord>, agents: {} as Record<string, PanelAgentState>, connected: true,
}))
vi.mock('../../client/document', () => ({ useClientState: () => null, useDocument: (_id: string, select: (d: unknown) => unknown) => select({ panels: data.panels }) }))
vi.mock('../../client/connections', () => ({ useConnectionState: () => ({ kind: data.connected ? 'connected' : 'offline' }) }))
vi.mock('../../services/agents', () => ({ useAgentPanels: (_id: string, select: (s: unknown) => unknown) => select(data.agents), AgentMark: () => null, showAgentChanges: vi.fn(async () => {}) }))
vi.mock('../app', () => ({ clientApp: () => ({ connections: { get: () => undefined }, machines: { machine: () => undefined } }) }))
const titles = vi.hoisted(() => ({ props: (record: { title: string }) => ({ record }) }))
vi.mock('../../client/host', () => ({
  usePanelTitles: () => titles,
  PanelTitle: ({ record, children }: { record: PanelRecord; children?: ReactNode }) => <span>{children ?? record.title}</span>,
}))
vi.mock('@client/host', async (original) => ({ ...await original<object>(), runPanelMenuItem: vi.fn(async () => true) }))
vi.mock('../navigation', () => ({ revealPanel: vi.fn(async () => true), selectWorkspace: vi.fn(async () => true) }))

let host: HTMLDivElement
let root: Root
const entries = [workspaceEntry('ws', { name: 'Cate' })]
const render = () => act(() => root.render(<><ThreadList entries={entries} open={['ws']} /><ContextMenuHost /></>))
const panel = (id: string) => { data.panels[id] = { id, type: 'terminal', title: id, fields: {} } }
const agent = (id: string, status: PanelAgentState['status'], canReceivePrompt = false) => {
  panel(id)
  data.agents = { ...data.agents, [id]: { panelId: id, agentId: 'codex', agentName: 'Codex', label: 'Codex', status, canReceivePrompt, present: status !== 'finished', session: null } }
}
const button = (text: string) => [...host.querySelectorAll('button')].find((b) => b.textContent?.includes(text))!

beforeEach(() => {
  data.panels = {}; data.agents = {}; data.connected = true
  host = document.createElement('div'); document.body.append(host); root = createRoot(host)
})
afterEach(() => { act(() => root.unmount()); host.remove() })

const rows = () => host.querySelectorAll('[aria-label="Needs attention"] [data-thread]')

it('lists questions and ready prompts in one section and leaves working agents to the tree', () => {
  agent('ready', 'waitingForInput', true); agent('question', 'waitingForInput'); agent('working', 'running')
  render()
  expect(rows()).toHaveLength(2)
  const section = host.querySelector('[aria-label="Needs attention"]')!
  expect(section.textContent).toContain('question')
  expect(section.textContent).toContain('ready')
  expect(section.textContent).not.toContain('working')
  act(() => button('question').click())
  expect(revealPanel).toHaveBeenCalledWith('ws', 'question')
})

it('lists a just opened agent like any other ready agent, fading its row in', () => {
  agent('opened', 'notRunning')
  render()
  expect(rows()).toHaveLength(1)
  expect(rows()[0].className).toContain('motion-safe:animate-sidebar-view-in')
})

it('keeps an identified resume ready while delivery is gated', () => {
  agent('restored', 'waitingForInput')
  data.agents.restored.resumeObserved = true
  render()
  expect(rows()[0]?.textContent).toContain('restored')
})

it('shows no popover on hover', () => {
  vi.useFakeTimers()
  try {
    agent('Review the changes', 'waitingForInput', true)
    render()
    act(() => { rows()[0].dispatchEvent(new MouseEvent('mouseover', { bubbles: true })) })
    act(() => { vi.advanceTimersByTime(1_000) })
    expect(document.querySelector('[role="tooltip"]')).toBeNull()
  } finally {
    vi.useRealTimers()
  }
})

it('lists no terminal without an agent', () => {
  panel('shell'); render()
  expect(rows()).toHaveLength(0)
})

it('leaves out exited agents and removes stale rows when disconnected or closed', () => {
  agent('done', 'finished'); agent('ready', 'waitingForInput', true); render()
  expect(rows()).toHaveLength(1)
  data.connected = false; render()
  expect(rows()).toHaveLength(0)
  data.connected = true; render()
  expect(rows()).toHaveLength(1)
  data.panels = {}; render()
  expect(rows()).toHaveLength(0)
})

it('aggregates open workspaces and removes a workspace when it closes', () => {
  agent('question', 'waitingForInput')
  const other = { ...entries[0], id: 'other', name: 'Website' }
  act(() => root.render(<ThreadList entries={[...entries, other]} open={['ws', 'other']} />))
  expect(host.querySelector('[aria-label="Needs attention"]')?.textContent).toContain('Website')
  expect(rows()).toHaveLength(2)
  act(() => root.render(<ThreadList entries={[...entries, other]} open={['ws']} />))
  expect(rows()).toHaveLength(1)
  expect(host.querySelector('[aria-label="Needs attention"]')?.textContent).not.toContain('Website')
})

it('shows one warning for all agents without status instead of a row each, which opens the agent settings', async () => {
  agent('untracked', 'notRunning'); data.agents.untracked.hooksMissing = true
  agent('untrusted', 'notRunning'); data.agents.untrusted.hooksNeedApproval = true
  render()
  expect(rows()).toHaveLength(0)
  const warnings = host.querySelectorAll('[data-unreported-agents]')
  expect(warnings).toHaveLength(1)
  expect(warnings[0].textContent).toContain('2 agents without Cate integration')
  await act(async () => (warnings[0] as HTMLButtonElement).click())
  expect(selectWorkspace).toHaveBeenCalledWith('ws')
  expect(useUIStore.getState().overlay).toEqual({ view: 'settings', section: 'agents' })
  useUIStore.setState(INITIAL_UI_STATE)
})

it('searches across open workspaces', () => {
  agent('Fix sidebar', 'waitingForInput', true)
  agent('Review docs', 'waitingForInput', true)
  const other = { ...entries[0], id: 'other', name: 'Website' }
  act(() => root.render(<ThreadList entries={[...entries, other]} open={['ws', 'other']} query="sidebar" />))
  expect(rows()).toHaveLength(2)
  act(() => root.render(<ThreadList entries={entries} open={['ws']} query="no matches" />))
  expect(host.textContent).toContain('No matching threads')
})

const menuRows = () => [...document.querySelectorAll<HTMLButtonElement>('[data-context-menu] [role^=menuitem]')]
const openMenu = (row: Element) => act(async () => { row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })) })
const pick = (label: string) => act(async () => { menuRows().find((row) => row.textContent?.startsWith(label))!.click() })

it('dismisses a thread until its agent works again', async () => {
  agent('ready', 'waitingForInput', true); render()
  await openMenu(rows()[0])
  await pick('Dismiss')
  expect(rows()).toHaveLength(0)
  // A dropped connection keeps it dismissed.
  data.connected = false; render()
  data.connected = true; render()
  expect(rows()).toHaveLength(0)
  agent('ready', 'running'); render()
  agent('ready', 'waitingForInput', true); render()
  expect(rows()).toHaveLength(1)
})

it('dismisses a thread with the button on its card, without opening its panel', () => {
  vi.mocked(revealPanel).mockClear()
  agent('ready', 'waitingForInput', true); agent('question', 'waitingForInput'); render()
  // A question stays until it is answered: no button.
  expect(host.querySelector('[aria-label="Dismiss question"]')).toBeNull()
  act(() => host.querySelector<HTMLButtonElement>('[aria-label="Dismiss ready"]')!.click())
  expect([...rows()].map((row) => row.getAttribute('data-thread'))).toEqual([expect.stringContaining('question')])
  expect(revealPanel).not.toHaveBeenCalled()
  agent('ready', 'running'); render()
  agent('ready', 'waitingForInput', true); render()
  expect(rows()).toHaveLength(2)
})

it('shows a dismissed thread again when its agent asks something, which cannot be dismissed', async () => {
  agent('ready', 'waitingForInput', true); render()
  await openMenu(rows()[0])
  await pick('Dismiss')
  agent('ready', 'waitingForInput'); render()
  expect(rows()).toHaveLength(1)
  await openMenu(rows()[0])
  expect(menuRows().map((row) => row.textContent)).toEqual(['Rename…', 'Close Agent'])
  await act(async () => { document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })) })
})

it('reviews the changes of the agent from its menu, showing its panel first', async () => {
  agent('ready', 'waitingForInput', true)
  data.agents.ready.changedLines = { additions: 42, deletions: 7 }
  render()
  await openMenu(rows()[0])
  await pick('Review Changes (+42 −7)')
  expect(revealPanel).toHaveBeenCalledWith('ws', 'ready')
  expect(showAgentChanges).toHaveBeenCalledWith({ workspaceId: 'ws', panelId: 'ready' })
})

it('renames and closes through the panel actions, the rename editing the card', async () => {
  agent('ready', 'waitingForInput', true); render()
  await openMenu(rows()[0])
  await pick('Close Agent')
  expect(runPanelMenuItem).toHaveBeenLastCalledWith('ws', 'ready', 'closePanel', expect.anything())
  vi.mocked(runPanelMenuItem).mockImplementationOnce(async (_ws, _panel, _id, options) => { options!.rename!(); return true })
  await openMenu(rows()[0])
  await pick('Rename…')
  expect(rows()[0].querySelector('input')!.value).toBe('ready')
})

it('keeps rename keystrokes away from sidebar shortcuts', async () => {
  const sidebarKeyDown = vi.fn()
  agent('ready', 'waitingForInput', true)
  act(() => root.render(<div onKeyDown={sidebarKeyDown}>
    <ThreadList entries={entries} open={['ws']} />
    <ContextMenuHost />
  </div>))
  vi.mocked(runPanelMenuItem).mockImplementationOnce(async (_ws, _panel, _id, options) => { options!.rename!(); return true })
  await openMenu(rows()[0])
  await pick('Rename…')
  const input = rows()[0].querySelector('input')!
  act(() => { input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Backspace', bubbles: true })) })
  expect(sidebarKeyDown).not.toHaveBeenCalled()
})

it('closes the menu when the agent goes back to work and shows the next wait', async () => {
  agent('ready', 'waitingForInput', true); render()
  await openMenu(rows()[0])
  expect(menuRows()).toHaveLength(3)
  agent('ready', 'running'); render()
  expect(rows()).toHaveLength(0)
  expect(menuRows()).toHaveLength(0)
  agent('ready', 'waitingForInput', true); render()
  expect(rows()).toHaveLength(1)
  expect(menuRows()).toHaveLength(0)
  await openMenu(rows()[0])
  await pick('Dismiss')
  expect(rows()).toHaveLength(0)
})
