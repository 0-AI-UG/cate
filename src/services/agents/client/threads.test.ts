import { describe, expect, it } from 'vitest'
import type { TerminalStatus } from '@services/terminal/contract'
import type { PanelAgentState } from '../contract'
import { ThreadWatch, groupThreads, threadActivityText } from './threads'

const terminal = (activity: TerminalStatus['activity'], patch: Partial<TerminalStatus> = {}): TerminalStatus => ({
  id: 't', panelId: 'p', pid: 1, shell: 'zsh', alive: true, exitCode: null, activity, cwd: null, viewers: 1, ...patch,
})
const agent = (patch: Partial<PanelAgentState>) => ({ panelId: 'p', agentId: 'claude-code', ...patch }) as PanelAgentState

describe('threads', () => {
  it('a command becomes a thread while it runs and waits on the person once it finished', () => {
    const threads = new ThreadWatch()
    expect(threads.activity('p', undefined, terminal({ type: 'idle' } as TerminalStatus['activity']))).toBeNull()
    expect(threads.activity('p', undefined, terminal({ type: 'running', processName: 'npm' } as TerminalStatus['activity']))).toEqual({ phase: 'running', label: 'npm' })
    expect(threads.activity('p', undefined, terminal({ type: 'idle' } as TerminalStatus['activity']))).toEqual({ phase: 'attention', label: 'Command finished' })
    threads.reset()
    expect(threads.activity('p', undefined, terminal({ type: 'idle' } as TerminalStatus['activity']))).toBeNull()
  })

  it('only an agent hook proves a blocking prompt, and blocked threads come first', () => {
    const threads = new ThreadWatch()
    expect(threads.activity('p', agent({ status: 'waitingForInput', canReceivePrompt: false }), undefined)).toEqual({ phase: 'blocked', label: 'Needs your response' })
    const grouped = groupThreads([{ id: 'a', phase: 'attention' as const }, { id: 'r', phase: 'running' as const }, { id: 'b', phase: 'blocked' as const }, { id: 'u', phase: 'unknown' as const }])
    expect(grouped).toEqual({ blocked: [{ id: 'b', phase: 'blocked' }], attention: [{ id: 'a', phase: 'attention' }], working: [{ id: 'r', phase: 'running' }], unknown: [{ id: 'u', phase: 'unknown' }] })
  })

  it('names why an agent reports no status', () => {
    const threads = new ThreadWatch()
    expect(threads.activity('p', agent({ status: 'notRunning', present: true, hooksMissing: true }), undefined)).toEqual({ phase: 'unknown', label: 'Hooks off', hooks: 'off' })
    expect(threads.activity('p', agent({ status: 'notRunning', present: true, hooksNeedApproval: true }), undefined)).toEqual({ phase: 'unknown', label: 'Hooks need approval', hooks: 'needsApproval' })
    expect(threads.activity('p', agent({ status: 'notRunning', present: true }), undefined)).toEqual({ phase: 'unknown', label: 'Status unavailable' })
  })

  it('shows reported activity and never substitutes the prompt', () => {
    const chat = { generation: 0, status: 'running' as const, canReceivePrompt: false, stepsSince: '2026-11-07T20:00:00Z', prompts: [],
      messages: [{ role: 'user' as const, text: 'explain this', createdAt: '2026-11-07T20:00:00Z' }], steps: [] }
    expect(threadActivityText(chat)).toBeNull()
    expect(threadActivityText({ ...chat, steps: [{ tool: 'Read', subject: 'README.md', at: '2026-11-07T20:00:02Z' }] })).toBe('Read: README.md')
    expect(threadActivityText({ ...chat, messages: [...chat.messages, { role: 'assistant', text: 'Checking the project structure.', createdAt: '2026-11-07T20:00:03Z' }] })).toBe('Checking the project structure.')
    expect(threadActivityText({ ...chat, steps: [{ tool: 'Read', subject: 'old.ts', at: '2026-11-07T19:00:00Z' }] })).toBeNull()
  })
})
