import { afterEach, describe, expect, it } from 'vitest'
import { setWorkspaceResolver } from '@kernel/rpc/client'
import type { ChannelEvent } from '@kernel/rpc/contract'
import { fakeStream } from '@services/agents/client/testing'
import type { AgentPanelStates, AgentPanelStatesChange, PanelAgentState } from '@services/agents/contract'
import type { TerminalStatusChange, TerminalStatuses } from '@services/terminal/contract'
import { threadKey } from '@services/agents/client'
import { MAIN_WINDOW } from '@workspace/document/contract'
import type { WorkspaceEntry } from '@client/machines'
import type { MobileWorkspace } from '../contract'
import type { MobileClient } from './boot'
import { createMobileThreads } from './threads'
import { add, attachTestWorkspace, buildDocument } from '../../../test/clientWorkspace'

const tick = () => new Promise((resolve) => setTimeout(resolve, 0))

const agent = (panelId: string, patch: Partial<PanelAgentState> = {}): PanelAgentState => ({
  panelId, agentId: 'claude-code', agentName: 'Claude Code', label: 'Claude Code', status: 'running',
  present: true, canReceivePrompt: false, session: null, ...patch,
})

function setup() {
  const panels = fakeStream<ChannelEvent<AgentPanelStates, AgentPanelStatesChange>>()
  const statuses = fakeStream<ChannelEvent<TerminalStatuses, TerminalStatusChange>>()
  const runtime = {
    agents: { panels: () => panels.sub },
    process: { statuses: () => statuses.sub },
  }
  const stopResolver = setWorkspaceResolver((id) => (id === 'ws' ? (runtime as never) : null))
  const connection = { workspaceId: 'ws', runtime, getState: () => ({ kind: 'connected' }), subscribe: () => () => {} }
  const entry: WorkspaceEntry = { id: 'ws', machine: 'm', root: '/cate', name: 'cate', lastOpenedAt: 0, open: true, work: [], devices: [] }
  const client = {
    connections: { getSnapshot: () => [connection], subscribe: () => () => {} },
    machines: { machine: (key: string) => (key === 'm' ? { name: 'studio' } : undefined) },
  } as unknown as MobileClient
  const ws = attachTestWorkspace('ws', buildDocument([
    add('a', { to: 'window', windowId: MAIN_WINDOW }),
    add('b', { to: 'window', windowId: MAIN_WINDOW }),
  ]))
  const threads = createMobileThreads(client)
  const workspace = { id: 'ws', name: 'cate', panels: [], worktrees: [], agents: [] } as unknown as MobileWorkspace
  const snapshot = () => threads.snapshot([entry, { ...entry, id: 'later', name: 'Archived project', open: false }], [workspace, { ...workspace, id: 'later', name: 'Archived project' }])
  return { threads, panels, statuses, snapshot, stop: () => { ws.detach(); stopResolver() } }
}

let cleanup = () => {}
afterEach(() => cleanup())

describe('mobile threads', () => {
  it('lists the threads that wait on the person, and the search filters threads and workspaces', async () => {
    const t = setup()
    cleanup = t.stop
    t.panels.emit({ kind: 'snapshot', rev: 0, snapshot: { a: agent('a', { status: 'waitingForInput' }), b: agent('b') } })
    await tick()
    const { threads, unreportedAgents, search } = t.snapshot()
    expect(threads).toMatchObject([{ key: threadKey('ws', 'a'), panelId: 'a', workspaceName: 'cate', machineName: 'studio' }])
    expect(unreportedAgents).toBeNull()
    expect(search).toEqual({ query: '', workspaceIds: ['ws', 'later'] })

    t.threads.setQuery('  cat ')
    expect(t.snapshot().threads).toHaveLength(1)
    expect(t.snapshot().search).toEqual({ query: 'cat', workspaceIds: ['ws'] })
    t.threads.setQuery('archived')
    expect(t.snapshot().threads).toEqual([])
    expect(t.snapshot().search).toEqual({ query: 'archived', workspaceIds: ['later'] })
    t.threads.setQuery('nothing')
    expect(t.snapshot().threads).toEqual([])
  })

  it('shows one warning for agents that report no status, instead of a thread each', async () => {
    const t = setup()
    cleanup = t.stop
    t.panels.emit({ kind: 'snapshot', rev: 0, snapshot: {
      a: agent('a', { status: 'notRunning', hooksMissing: true }),
      b: agent('b', { status: 'notRunning', hooksNeedApproval: true }),
    } })
    await tick()
    expect(t.snapshot().threads).toEqual([])
    expect(t.snapshot().unreportedAgents).toEqual({ count: 2, workspaceId: 'ws' })
  })
})
