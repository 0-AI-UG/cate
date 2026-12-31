import { afterEach, expect, it, vi } from 'vitest'
import type { ChannelEvent } from '@kernel/rpc/contract'
import { setWorkspaceResolver } from '@kernel/rpc/client'
import type { AgentPanelStates, AgentPanelStatesChange, PanelAgentState } from '../contract'
import { onAgentsWorking } from './working'
import { fakeStream } from './testing'

const panel = (status: PanelAgentState['status']): PanelAgentState => ({
  panelId: 'p1', agentId: 'codex', agentName: 'Codex', label: 'Codex', status,
  present: true, canReceivePrompt: status !== 'running', session: null,
})

let stopResolver = () => {}
afterEach(() => stopResolver())

it('tells when a panel\'s agent works again, per open workspace, and detaches', () => {
  const panels = fakeStream<ChannelEvent<AgentPanelStates, AgentPanelStatesChange>>()
  const runtime = { agents: { panels: vi.fn(() => panels.sub) } }
  stopResolver = setWorkspaceResolver((id) => (id === 'ws' ? (runtime as never) : null))
  let list = [{ workspaceId: 'ws' }]
  const listeners = new Set<() => void>()
  const working = vi.fn()

  const stop = onAgentsWorking({ getSnapshot: () => list, subscribe: (l) => { listeners.add(l); return () => listeners.delete(l) } }, working)
  panels.emit({ kind: 'snapshot', rev: 1, snapshot: { p1: panel('waitingForInput') } })
  expect(working).not.toHaveBeenCalled()
  panels.emit({ kind: 'change', rev: 2, change: { p1: panel('running') } })
  expect(working).toHaveBeenCalledWith('ws', 'p1')

  list = []
  for (const l of listeners) l()
  expect(panels.sub.cancel).toHaveBeenCalled()
  stop()
})

it('counts what only still runs beside a turn that is over as no work, but an answered question as answered', () => {
  const panels = fakeStream<ChannelEvent<AgentPanelStates, AgentPanelStatesChange>>()
  const runtime = { agents: { panels: vi.fn(() => panels.sub) } }
  stopResolver = setWorkspaceResolver((id) => (id === 'ws-bg' ? (runtime as never) : null))
  const working = vi.fn()
  const stop = onAgentsWorking({ getSnapshot: () => [{ workspaceId: 'ws-bg' }], subscribe: () => () => {} }, working)
  const background = [{ id: 'b', kind: 'command' as const, title: 'Build', startedAt: new Date(0).toISOString() }]
  const left = { ...panel('waitingForInput'), background }

  panels.emit({ kind: 'snapshot', rev: 1, snapshot: { p1: left } })
  expect(working).not.toHaveBeenCalled()
  // What it started asks, and is answered: it runs on in the background.
  panels.emit({ kind: 'change', rev: 2, change: { p1: { ...left, canReceivePrompt: false } } })
  expect(working).not.toHaveBeenCalled()
  panels.emit({ kind: 'change', rev: 3, change: { p1: left } })
  expect(working).toHaveBeenCalledExactlyOnceWith('ws-bg', 'p1')
  stop()
})
