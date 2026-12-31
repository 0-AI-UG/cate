import { beforeEach, describe, expect, it } from 'vitest'
import { AGENTS, normalizeAgentHookPayload, type AgentId } from '../contract'
import { createAgentStatusMachine, type AgentStatusChange, type AgentStatusMachine } from './status'

const PTY = 'pty-agent-status'
const SESSION = 'session-agent-status'

interface AgentLifecycleFixture {
  agentId: AgentId
  sessionStart: Record<string, unknown>
  turnStart: Record<string, unknown>
  turnEnd: Record<string, unknown>
}

interface PermissionFixture {
  agentId: AgentId
  turnStart: Record<string, unknown>
  permissionWait: Record<string, unknown>
}

const fixtures: AgentLifecycleFixture[] = [
  { agentId: 'pi', sessionStart: { type: 'session_start', sessionId: SESSION }, turnStart: { type: 'before_agent_start', sessionId: SESSION }, turnEnd: { type: 'agent_settled', sessionId: SESSION } },
  {
    agentId: 'claude-code',
    sessionStart: { hook_event_name: 'SessionStart', session_id: SESSION },
    turnStart: { hook_event_name: 'TurnStart', prompt: 'go', session_id: SESSION },
    turnEnd: { hook_event_name: 'TurnEnd', session_id: SESSION },
  },
  {
    agentId: 'codex',
    sessionStart: { hook_event_name: 'SessionStart', session_id: SESSION },
    turnStart: { hook_event_name: 'TurnStart', session_id: SESSION },
    turnEnd: { hook_event_name: 'TurnEnd', session_id: SESSION },
  },
  {
    agentId: 'opencode',
    sessionStart: { type: 'session.created', sessionID: SESSION },
    turnStart: { type: 'session.status', sessionID: SESSION, status: { type: 'busy' } },
    turnEnd: { type: 'session.status', sessionID: SESSION, status: { type: 'idle' } },
  },
]

const permissionFixtures: PermissionFixture[] = [
  {
    agentId: 'claude-code',
    turnStart: { hook_event_name: 'TurnStart', prompt: 'go', session_id: SESSION },
    permissionWait: { hook_event_name: 'Ask', ask_id: 'a', session_id: SESSION },
  },
  {
    agentId: 'codex',
    turnStart: { hook_event_name: 'TurnStart', session_id: SESSION },
    permissionWait: {
      hook_event_name: 'Ask',
      ask_id: 'a',
      session_id: SESSION,
      turn_id: 'turn-1',
      tool_name: 'Bash',
    },
  },
  {
    agentId: 'opencode',
    turnStart: { type: 'session.status', sessionID: SESSION, status: { type: 'busy' } },
    permissionWait: { type: 'permission.asked', requestID: 'per', sessionID: SESSION },
  },
]

let machine: AgentStatusMachine
/** Changes that reach the user (a notification). */
let attention: AgentStatusChange[]

function state(): string {
  return machine.status(PTY)
}

function emit(agentId: AgentId, raw: Record<string, unknown>): void {
  const event = normalizeAgentHookPayload(agentId, PTY, raw)
  expect(event, `${agentId} payload normalizes`).not.toBeNull()
  machine.noteHookEvent(event!)
}

describe('coding-agent hook status integration', () => {
  beforeEach(() => {
    attention = []
    machine = createAgentStatusMachine((change) => { if (change.attention) attention.push(change) })
    machine.notePresence(PTY, true, false, null)
  })

  it('covers every registered coding-agent CLI', () => {
    expect(fixtures.map((fixture) => fixture.agentId).sort()).toEqual(AGENTS.map((agent) => agent.id).sort())
  })

  it.each(fixtures)('$agentId remains stable across consecutive turns', ({
    agentId,
    sessionStart,
    turnStart,
    turnEnd,
  }) => {
    emit(agentId, sessionStart)
    expect(state()).toBe('waitingForInput')

    emit(agentId, turnStart)
    expect(state()).toBe('running')
    emit(agentId, turnEnd)
    expect(state()).toBe('waitingForInput')

    emit(agentId, turnStart)
    expect(state()).toBe('running')
    emit(agentId, turnEnd)
    expect(state()).toBe('waitingForInput')
  })

  it.each(permissionFixtures)(
    '$agentId resumes as soon as a permission is answered',
    ({ agentId, turnStart, permissionWait }) => {
      emit(agentId, turnStart)
      emit(agentId, permissionWait)
      expect(state()).toBe('waitingForInput')
      emit(agentId, agentId === 'opencode' ? { type: 'permission.replied', requestID: 'per', sessionID: SESSION, reply: 'once' } : { hook_event_name: 'AskEnd', ask_id: 'a', session_id: SESSION })
      expect(state()).toBe('running')
    },
  )

  it.each(['claude-code', 'codex'] as const)('%s notifies when it asks', (agentId) => {
    emit(agentId, fixtures.find((f) => f.agentId === agentId)!.turnStart)
    emit(agentId, { hook_event_name: 'PreToolUse', tool_name: 'Bash', tool_use_id: 'a', session_id: SESSION })
    expect(attention).toEqual([])
    emit(agentId, { hook_event_name: 'Ask', tool_name: 'Bash', tool_use_id: 'a', ask_id: 'a', tool_input: { command: 'ls' }, session_id: SESSION })
    expect(state()).toBe('waitingForInput')
    expect(machine.canReceivePrompt(PTY)).toBe(false)
    expect(attention).toHaveLength(1)
    expect(attention[0].attention?.permission).toBe('ls')
  })

  it.each(['codex', 'claude-code'] as const)('%s child hooks cannot mark the parent as ready', (agentId) => {
    emit(agentId, fixtures.find((f) => f.agentId === agentId)!.turnStart)
    for (const hook_event_name of ['SessionStart', 'Stop', 'TurnEnd', 'SessionEnd']) {
      expect(normalizeAgentHookPayload(agentId, PTY, {
        hook_event_name, session_id: 'child-session', agent_id: 'child-agent',
      })).toBeNull()
    }
    expect(state()).toBe('running')
    expect(attention).toEqual([])
  })

  it.each(fixtures)('$agentId ignores a different session ending mid-turn', (fixture) => {
    emit(fixture.agentId, fixture.turnStart)
    emit(fixture.agentId, {
      ...fixture.turnEnd, session_id: 'previous', sessionId: 'previous', sessionID: 'previous',
    })
    expect(state()).toBe('running')
    expect(attention).toEqual([])
  })

  it.each([
    ['opencode', { type: 'tool.execute.before' }],
  ] as const)('%s ordinary tool checks never imply a human wait', (agentId, raw) => {
    emit(agentId, fixtures.find((f) => f.agentId === agentId)!.turnStart)
    expect(normalizeAgentHookPayload(agentId, PTY, raw)).toBeNull()
    expect(state()).toBe('running')
    expect(attention).toEqual([])
  })
})
