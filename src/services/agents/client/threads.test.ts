import { describe, expect, it } from 'vitest'
import type { TerminalStatus } from '@services/terminal/contract'
import type { PanelAgentState } from '../contract'
import { ThreadWatch, mergeThreads, threadKey, type WorkspaceThreadsInput } from './threads'

const terminal = (activity: TerminalStatus['activity'], patch: Partial<TerminalStatus> = {}): TerminalStatus => ({
  id: 't', panelId: 'p', pid: 1, shell: 'zsh', alive: true, exitCode: null, activity, cwd: null, viewers: 1, ...patch,
})
const agent = (patch: Partial<PanelAgentState>) => ({ panelId: 'p', agentId: 'claude-code', ...patch }) as PanelAgentState

const panel = (id: string, title = '') => ({ id, type: 'terminal' as const, title, fields: {} })
const input = (patch: Partial<WorkspaceThreadsInput>): WorkspaceThreadsInput => ({
  workspaceId: 'ws', workspaceName: 'cate', machineName: 'studio', panels: { p: panel('p') }, agents: {}, terminals: {}, ...patch,
})
const listed = (watch: ThreadWatch, patch: Partial<WorkspaceThreadsInput>) => watch.read(input(patch)).threads.map((t) => t.panel.id)

describe('threads', () => {
  it('a finished command waits on the person; a running one is no thread', () => {
    const watch = new ThreadWatch()
    const idle = { t: terminal({ type: 'idle' } as TerminalStatus['activity']) }
    expect(listed(watch, { terminals: idle })).toEqual([])
    expect(listed(watch, { terminals: { t: terminal({ type: 'running', processName: 'npm' } as TerminalStatus['activity']) } })).toEqual([])
    expect(listed(watch, { terminals: idle })).toEqual(['p'])
    watch.reset()
    expect(listed(watch, { terminals: idle })).toEqual([])
  })

  it('an agent waits on the person when its turn is over or it asks something', () => {
    const watch = new ThreadWatch()
    expect(listed(watch, { agents: { p: agent({ status: 'waitingForInput', canReceivePrompt: true, present: true }) } })).toEqual(['p'])
    expect(listed(watch, { agents: { p: agent({ status: 'waitingForInput', canReceivePrompt: false, present: true }) } })).toEqual(['p'])
    // Just opened, before its first hook: ready like any other.
    expect(listed(watch, { agents: { p: agent({ status: 'notRunning', present: true }) } })).toEqual(['p'])
    expect(listed(watch, { agents: { p: agent({ status: 'running', present: true }) } })).toEqual([])
    expect(listed(watch, { agents: { p: agent({ status: 'finished', present: false }) } })).toEqual([])
  })

  it('agents without status are no threads and add up to one warning', () => {
    const watch = new ThreadWatch()
    const read = watch.read(input({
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

  it('builds a workspace\'s threads from its panels, agents and terminals', () => {
    const watch = new ThreadWatch()
    const read = watch.read(input({
      panels: { a: panel('a', 'Fix tests'), b: panel('b'), idle: panel('idle') },
      agents: { a: agent({ panelId: 'a', agentName: 'Claude Code', status: 'waitingForInput', canReceivePrompt: true, present: true }) },
      terminals: { t: terminal({ type: 'running', processName: 'npm' } as TerminalStatus['activity'], { panelId: 'b' }) },
    }))
    expect(read.threads).toMatchObject([
      { key: threadKey('ws', 'a'), workspaceId: 'ws', workspaceName: 'cate', machineName: 'studio', title: 'Fix tests', agentId: 'claude-code', agentName: 'Claude Code' },
    ])
  })
})
