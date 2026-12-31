import { describe, expect, it } from 'vitest'
import { AGENTS } from './registry'
import { agentAttentionNotification, agentPhase, openTerminalAgent, type PanelAgentState } from './session'

describe('openTerminalAgent', () => {
  // The same rule for every CLI: open as soon as its command runs in the
  // terminal, whether or not its hooks speak before the first prompt.
  for (const agent of AGENTS) {
    it(`${agent.displayName}: \`${agent.command}\` is open before any hook`, () => {
      expect(openTerminalAgent({ type: 'running', processName: agent.command }, null, false)).toBe(agent)
    })

    it(`${agent.displayName}: a hook-reported agent is open whatever runs in the foreground`, () => {
      expect(openTerminalAgent({ type: 'running', processName: 'tmux' }, agent.id, true)).toBe(agent)
    })
  }

  it('a plain shell or another program is not an agent', () => {
    expect(openTerminalAgent({ type: 'idle' }, null, false)).toBeNull()
    expect(openTerminalAgent({ type: 'running', processName: 'vim' }, null, false)).toBeNull()
  })

  it('an exited agent is not open even though its id is kept for the footer', () => {
    expect(openTerminalAgent({ type: 'idle' }, 'codex', false)).toBeNull()
  })
})

describe('agentAttentionNotification', () => {
  it('says what a blocked agent asks for, or that it waits for input', () => {
    expect(agentAttentionNotification({ panelId: 'p', agentName: 'Codex', permission: 'rm -rf build' })).toEqual({
      kind: 'agent.needsPermission', panelId: 'p', title: 'Codex needs permission', body: 'rm -rf build',
    })
    expect(agentAttentionNotification({ panelId: 'p', agentName: 'Codex', permission: 'Which color?', question: { askId: 'q1' } })).toEqual({
      kind: 'agent.question', panelId: 'p', title: 'Codex has a question', body: 'Which color?', askId: 'q1',
    })
    expect(agentAttentionNotification({ panelId: 'p', agentName: null })).toEqual({
      kind: 'agent.needsInput', panelId: 'p', title: 'Agent needs input', body: 'Agent is waiting for your response.',
    })
  })
})

describe('the notification of a reply', () => {
  const work = (...kinds: Array<'command' | 'agent'>) => kinds.map((kind, i) => ({ id: `${i}`, kind, title: 'x', startedAt: new Date(0).toISOString() }))
  it.each([
    [work(), 'Codex is waiting for your response.'],
    [work('command'), 'Codex has replied. 1 command is still running.'],
    [work('command', 'command'), 'Codex has replied. 2 commands are still running.'],
    [work('agent'), 'Codex has replied. 1 agent is still running.'],
    [work('agent', 'agent'), 'Codex has replied. 2 agents are still running.'],
    [work('command', 'agent'), 'Codex has replied. 1 command and 1 agent are still running.'],
    [work('command', 'agent', 'agent'), 'Codex has replied. 1 command and 2 agents are still running.'],
  ])('says in plain words what still runs', (running, body) => {
    expect(agentAttentionNotification({ panelId: 'p', agentName: 'Codex', running })).toMatchObject({ kind: 'agent.needsInput', body })
  })
})

describe('agentPhase', () => {
  const base: PanelAgentState = { panelId: 'p', agentId: 'claude-code', agentName: 'Claude', label: 'Claude', status: 'notRunning', present: false, canReceivePrompt: false, session: null }
  it('maps the runtime status to the one phase every view reads', () => {
    expect(agentPhase(undefined)).toBeNull()
    expect(agentPhase(base)).toBeNull()
    // Just opened, before its first hook: ready, unless its hooks cannot report.
    expect(agentPhase({ ...base, present: true })).toBe('attention')
    expect(agentPhase({ ...base, present: true, hooksMissing: true })).toBe('unknown')
    expect(agentPhase({ ...base, present: true, hooksUnconfirmed: true })).toBe('unknown')
    // Hooks that cannot report make any status unknown (a launch prompt's
    // running included), so nothing shimmers or waits on a guess.
    expect(agentPhase({ ...base, present: true, status: 'running', hooksMissing: true })).toBe('unknown')
    expect(agentPhase({ ...base, present: true, status: 'waitingForInput', canReceivePrompt: true, hooksUnconfirmed: true })).toBe('unknown')
    expect(agentPhase({ ...base, present: true, status: 'running' })).toBe('running')
    expect(agentPhase({ ...base, present: true, status: 'waitingForInput', canReceivePrompt: true })).toBe('attention')
    expect(agentPhase({ ...base, present: true, status: 'waitingForInput' })).toBe('blocked')
    expect(agentPhase({ ...base, status: 'finished' })).toBe('finished')
  })

  it('does not wait on the person while what it started runs, unless something asks', () => {
    for (const kind of ['command', 'agent'] as const) {
      const background = [{ id: 'b', kind, title: 'Build', startedAt: new Date(0).toISOString() }]
      const waiting = { ...base, present: true, status: 'waitingForInput' as const, background }
      expect(agentPhase({ ...waiting, canReceivePrompt: true })).toBe('running')
      expect(agentPhase({ ...waiting, canReceivePrompt: false })).toBe('blocked')
      expect(agentPhase({ ...waiting, canReceivePrompt: true, background: [] })).toBe('attention')
    }
  })
})
