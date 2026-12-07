import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { beforeEach, afterEach, expect, it, vi } from 'vitest'
import type { PanelAgentState } from '@services/agents/contract'
import type { TerminalStatus } from '@services/terminal/contract'
import type { PanelRecord } from '@workspace/document/contract'
import { ThreadList } from './ThreadList'
import { revealPanel, selectWorkspace } from '../navigation'

const data = vi.hoisted(() => ({
  panels: {} as Record<string, PanelRecord>, agents: {} as Record<string, PanelAgentState>, terminals: {} as Record<string, TerminalStatus>, connected: true,
}))
vi.mock('../../client/document', () => ({ useClientState: () => null, useDocument: (_id: string, select: (d: unknown) => unknown) => select({ panels: data.panels }) }))
vi.mock('../../client/connections', () => ({ useConnectionState: () => ({ kind: data.connected ? 'connected' : 'offline' }) }))
vi.mock('../../services/agents', () => ({ useAgentPanels: (_id: string, select: (s: unknown) => unknown) => select(data.agents), AgentMark: () => null }))
vi.mock('../state/statusStore', () => ({ useTerminalStatuses: () => data.terminals }))
vi.mock('../app', () => ({ clientApp: () => ({ connections: { get: () => undefined } }) }))
const titles = vi.hoisted(() => ({ props: (record: { title: string }) => ({ record }) }))
vi.mock('../../client/host', () => ({
  usePanelTitles: () => titles,
  PanelTitle: ({ record }: { record: PanelRecord }) => <span>{record.title}</span>,
}))
vi.mock('../navigation', () => ({ revealPanel: vi.fn(async () => true), selectWorkspace: vi.fn(async () => true) }))

let host: HTMLDivElement
let root: Root
const entries = [{ id: 'ws', kind: 'local' as const, name: 'Cate', root: '/cate', lastOpenedAt: 1 }]
const render = () => act(() => root.render(<ThreadList entries={entries} open={['ws']} />))
const panel = (id: string) => { data.panels[id] = { id, type: 'terminal', title: id, fields: {} } }
const agent = (id: string, status: PanelAgentState['status'], canReceivePrompt = false) => {
  panel(id)
  data.agents = { ...data.agents, [id]: { panelId: id, agentId: 'codex', agentName: 'Codex', label: 'Codex', status, canReceivePrompt, present: status !== 'finished', session: null, contextPolicy: null } }
}
const terminal = (id: string, running: boolean) => {
  panel(id)
  data.terminals = { ...data.terminals, [id]: { id, panelId: id, activity: running ? { type: 'running', processName: 'npm test' } : { type: 'idle' }, alive: true, exitCode: null, cwd: '/cate', pid: 1, shell: 'zsh', viewers: 1 } }
}
const button = (text: string) => [...host.querySelectorAll('button')].find((b) => b.textContent?.includes(text))!

beforeEach(() => {
  data.panels = {}; data.agents = {}; data.terminals = {}; data.connected = true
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

it('surfaces a finished command, not an idle or running shell', () => {
  terminal('shell', false); render()
  expect(rows()).toHaveLength(0)
  terminal('shell', true); render()
  expect(rows()).toHaveLength(0)
  terminal('shell', false); render()
  expect(rows()).toHaveLength(1)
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

it('shows one warning for all agents without status instead of a row each', async () => {
  agent('untracked', 'notRunning'); data.agents.untracked.hooksMissing = true
  agent('untrusted', 'notRunning'); data.agents.untrusted.hooksNeedApproval = true
  render()
  expect(rows()).toHaveLength(0)
  const warnings = host.querySelectorAll('[data-unreported-agents]')
  expect(warnings).toHaveLength(1)
  expect(warnings[0].textContent).toContain('2 agents without Cate integration')
  await act(async () => (warnings[0] as HTMLButtonElement).click())
  expect(selectWorkspace).toHaveBeenCalledWith('ws')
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
