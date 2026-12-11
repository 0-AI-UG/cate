import { describe, expect, it } from 'vitest'
import type { PanelAgentState } from '../contract'
import { mergeThreads, threadKey, workspaceThreads, type WorkspaceThreadsInput } from './threads'

const agent = (patch: Partial<PanelAgentState>) => ({ panelId: 'p', agentId: 'claude-code', ...patch }) as PanelAgentState

const panel = (id: string, title = '') => ({ id, type: 'terminal' as const, title, fields: {} })
const input = (patch: Partial<WorkspaceThreadsInput>): WorkspaceThreadsInput => ({
  workspaceId: 'ws', workspaceName: 'cate', machineName: 'studio', panels: { p: panel('p') }, agents: {}, ...patch,
})
const listed = (patch: Partial<WorkspaceThreadsInput>) => workspaceThreads(input(patch)).threads.map((t) => t.panel.id)

describe('threads', () => {
  it('a panel without an agent is never a thread', () => {
    expect(listed({})).toEqual([])
  })

  it('an agent waits on the person when its turn is over or it asks something', () => {
    expect(listed({ agents: { p: agent({ status: 'waitingForInput', canReceivePrompt: true, present: true }) } })).toEqual(['p'])
    expect(listed({ agents: { p: agent({ status: 'waitingForInput', canReceivePrompt: false, present: true }) } })).toEqual(['p'])
    // Just opened, before its first hook: ready like any other.
    expect(listed({ agents: { p: agent({ status: 'notRunning', present: true }) } })).toEqual(['p'])
    expect(listed({ agents: { p: agent({ status: 'running', present: true }) } })).toEqual([])
    expect(listed({ agents: { p: agent({ status: 'finished', present: false }) } })).toEqual([])
    expect(listed({ agents: { p: agent({ status: 'notRunning', present: false }) } })).toEqual([])
  })

  it('agents without status are no threads and add up to one warning', () => {
    const read = workspaceThreads(input({
      panels: { a: panel('a'), b: panel('b'), c: panel('c') },
      agents: {
        a: agent({ panelId: 'a', status: 'notRunning', present: true, hooksMissing: true }),
        b: agent({ panelId: 'b', status: 'notRunning', present: true, hooksNeedApproval: true }),
        c: agent({ panelId: 'c', status: 'notRunning', present: false, hooksMissing: true }),
      },
    }))
    expect(read).toEqual({ workspaceId: 'ws', threads: [], unreported: 2 })
    const other = { workspaceId: 'other', threads: [], unreported: 1 }
    expect(mergeThreads([{ workspaceId: 'ws', threads: [], unreported: 0 }, other, read]).unreported).toEqual({ count: 3, workspaceId: 'other' })
    expect(mergeThreads([{ workspaceId: 'ws', threads: [], unreported: 0 }]).unreported).toBeNull()
  })

  it('builds a workspace\'s threads from its panels and agents', () => {
    const read = workspaceThreads(input({
      panels: { a: panel('a', 'Fix tests'), b: panel('b'), idle: panel('idle') },
      agents: { a: agent({ panelId: 'a', agentName: 'Claude Code', status: 'waitingForInput', canReceivePrompt: true, present: true }) },
    }))
    expect(read.threads).toMatchObject([
      { key: threadKey('ws', 'a'), workspaceId: 'ws', workspaceName: 'cate', machineName: 'studio', title: 'Fix tests', agentId: 'claude-code', agentName: 'Claude Code' },
    ])
  })
})
