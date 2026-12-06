import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { beforeEach, afterEach, expect, it, vi } from 'vitest'
import type { PanelAgentState } from '@services/agents/contract'
import type { TerminalStatus } from '@services/terminal/contract'
import type { PanelRecord } from '@workspace/document/contract'
import { ThreadList } from './ThreadList'
import { revealPanel } from '../navigation'

const data = vi.hoisted(() => ({
  panels: {} as Record<string, PanelRecord>, agents: {} as Record<string, PanelAgentState>, terminals: {} as Record<string, TerminalStatus>, connected: true,
}))
vi.mock('../../client/document', () => ({ useClientState: () => null, useDocument: (_id: string, select: (d: unknown) => unknown) => select({ panels: data.panels }) }))
vi.mock('../../client/connections', () => ({ useConnectionState: () => ({ kind: data.connected ? 'connected' : 'offline' }) }))
vi.mock('../../services/agents', () => ({ useAgentPanels: (_id: string, select: (s: unknown) => unknown) => select(data.agents), AgentMark: () => null }))
vi.mock('@services/agents/client', async (original) => ({ ...await original<object>(), watchAgentChat: () => ({ get: () => null, subscribe: () => () => {}, release: () => {} }) }))
vi.mock('../state/statusStore', () => ({ useTerminalStatuses: () => data.terminals }))
vi.mock('../app', () => ({ clientApp: () => ({ connections: { get: () => undefined } }) }))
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

it('prioritizes blocking questions over ready prompts and working agents', () => {
  agent('ready', 'waitingForInput', true); agent('question', 'waitingForInput'); agent('working', 'running')
  render()
  const attention = host.querySelector('[aria-label="Needs your response"]')!
  expect([...attention.querySelectorAll('[data-thread-phase]')].map((el) => el.getAttribute('data-thread-phase'))).toEqual(['blocked'])
  expect(host.querySelector('[aria-label="Needs attention"] [data-thread-phase="attention"]')).not.toBeNull()
  expect(attention.textContent).toContain('Needs your response')
  expect(host.querySelector('[aria-label="In progress"]')?.textContent).toContain('Working')
  act(() => button('question').click())
  expect(revealPanel).toHaveBeenCalledWith('ws', 'question')
})

it('keeps an identified resume in the Ready section while delivery is gated', () => {
  agent('restored', 'waitingForInput')
  data.agents.restored.resumeObserved = true
  render()
  const ready = host.querySelector('[aria-label="Needs attention"] [data-thread-phase="attention"]')
  expect(ready?.textContent).toContain('restored')
  expect(ready?.textContent).toContain('Ready for your next prompt')
})

it('shows thread details on hover', () => {
  vi.useFakeTimers()
  try {
    agent('Review the changes', 'waitingForInput', true)
    render()
    const row = host.querySelector('[data-thread-phase="attention"]')!
    act(() => { row.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })) })
    act(() => { vi.advanceTimersByTime(250) })
    const tooltip = document.querySelector('[role="tooltip"]')!
    expect(tooltip.textContent).toContain('Review the changes')
    expect(tooltip.textContent).toContain('Cate')
    expect(tooltip.textContent).toContain('This device')
    expect(tooltip.textContent).toContain('Codex')
  } finally {
    vi.useRealTimers()
  }
})

it('surfaces shell command completion without treating an initially idle shell as a question', () => {
  terminal('shell', false); render()
  expect(host.querySelector('[aria-label="Needs your response"]')).toBeNull()
  terminal('shell', true); render()
  terminal('shell', false); render()
  expect(host.querySelector('[aria-label="Needs attention"]')?.textContent).toContain('Command finished')
})

it('leaves out exited agents and removes stale rows when disconnected or closed', () => {
  agent('done', 'finished'); agent('ready', 'waitingForInput', true); render()
  expect(host.querySelectorAll('[data-thread-phase]')).toHaveLength(1)
  data.connected = false; render()
  expect(host.querySelectorAll('[data-thread-phase]')).toHaveLength(0)
  data.connected = true; render()
  expect(host.querySelectorAll('[data-thread-phase]')).toHaveLength(1)
  data.panels = {}; render()
  expect(host.querySelectorAll('[data-thread-phase]')).toHaveLength(0)
})

it('aggregates open workspaces and removes a workspace when it closes', () => {
  agent('question', 'waitingForInput')
  const other = { ...entries[0], id: 'other', name: 'Website' }
  act(() => root.render(<ThreadList entries={[...entries, other]} open={['ws', 'other']} />))
  expect(host.querySelector('[aria-label="Needs your response"]')?.textContent).toContain('Website')
  expect(host.querySelectorAll('[data-thread-phase="blocked"]')).toHaveLength(2)
  act(() => root.render(<ThreadList entries={[...entries, other]} open={['ws']} />))
  expect(host.querySelectorAll('[data-thread-phase="blocked"]')).toHaveLength(1)
  expect(host.querySelector('[aria-label="Needs your response"]')?.textContent).not.toContain('Website')
})


it('explains missing hooks instead of claiming the agent is working', () => {
  agent('untracked', 'notRunning')
  data.agents.untracked.hooksMissing = true
  render()
  expect(host.textContent).toContain('Hooks off')
  expect(host.querySelector('[aria-label="Enable status for untracked"]')).not.toBeNull()
  expect(host.querySelector('[data-thread-phase="running"]')).toBeNull()
})

it('explains Codex hook approval without claiming it is working', () => {
  agent('untrusted', 'notRunning')
  data.agents.untrusted.hooksNeedApproval = true
  render()
  expect(host.textContent).toContain('Hooks need approval')
  expect(host.textContent).toContain('Open /hooks in Codex')
  expect(host.querySelector('[data-thread-phase="running"]')).toBeNull()
})


it('searches across open workspaces', () => {
  agent('Fix sidebar', 'waitingForInput', true)
  agent('Review docs', 'running')
  const other = { ...entries[0], id: 'other', name: 'Website' }
  act(() => root.render(<ThreadList entries={[...entries, other]} open={['ws', 'other']} query="sidebar" />))
  expect(host.querySelectorAll('[data-thread-phase]')).toHaveLength(2)
  act(() => root.render(<ThreadList entries={entries} open={['ws']} query="no matches" />))
  expect(host.textContent).toContain('No matching threads')
})
