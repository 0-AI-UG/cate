import { beforeEach, describe, expect, it, vi } from 'vitest'
import {
  AGENT_DEFS,
  agentAttentionNotification,
  type AgentHookEvent,
  type AgentHookEventKind,
  type AgentId,
} from '../contract'
import { AGENT_BOOT_MS, createAgentStatusMachine, resolveAgentStatus, type AgentStatusMachine } from './status'

describe('resolveAgentState', () => {
  it('not present, never was → notRunning', () => {
    expect(resolveAgentStatus({ present: false, wasPresent: false, active: false })).toBe('notRunning')
  })

  it('disappeared after being present → finished', () => {
    expect(resolveAgentStatus({ present: false, wasPresent: true, active: false })).toBe('finished')
  })

  it('present + active turn → running', () => {
    expect(resolveAgentStatus({ present: true, wasPresent: true, active: true })).toBe('running')
  })

  it('present + idle → waitingForInput', () => {
    expect(resolveAgentStatus({ present: true, wasPresent: true, active: false })).toBe('waitingForInput')
  })

  it('activity is ignored when the agent is gone', () => {
    expect(resolveAgentStatus({ present: false, wasPresent: false, active: true })).toBe('notRunning')
  })

  it('a confirmed human permission wait waits; a check keeps running', () => {
    expect(resolveAgentStatus({ present: true, wasPresent: true, active: true, permission: 'waiting' })).toBe('waitingForInput')
    expect(resolveAgentStatus({ present: true, wasPresent: true, active: true, permission: 'checking' })).toBe('running')
  })
})

const PTY = 'pty-1'

let machine: AgentStatusMachine
let notify: ReturnType<typeof vi.fn<(event: unknown) => void>>

function setUpCoordinator(): void {
  notify = vi.fn()
  machine = createAgentStatusMachine((change) => {
    if (change.attention) {
      notify(agentAttentionNotification({
        panelId: 'panel-1',
        agentName: change.agentId ? AGENT_DEFS[change.agentId].displayName : null,
        permission: change.attention.permission,
      }))
    }
  })
}

const state = (): string => machine.status(PTY)
const noteAgentPresence = (terminalId: string, present: boolean, processOnly = false): void =>
  machine.notePresence(terminalId, present, processOnly, null)
const noteAgentHookEvent = (event: AgentHookEvent): void => { machine.noteHookEvent(event) }
const noteAgentInputSubmitted = (terminalId: string): void => {
  machine.noteHookEvent({ terminalId, agentId: machine.agentId(terminalId) ?? 'codex', kind: 'input-submit', sessionId: 'session-1', raw: {} })
}
const canAgentReceivePrompt = (terminalId: string): boolean => machine.canReceivePrompt(terminalId)
const forgetAgentTracker = (terminalId: string): void => machine.forget(terminalId)

function hookEvent(
  kind: AgentHookEventKind,
  agentId: AgentId = 'claude-code',
  raw: Record<string, unknown> = {},
): AgentHookEvent {
  return { terminalId: PTY, agentId, kind, sessionId: 'session-1', raw }
}

describe('agent activity coordinator (hook FSM + presence edges)', () => {
  beforeEach(setUpCoordinator)

  it('a prompt typed as the turn before ended, named after that turn, still ends with its own turn', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent({ ...hookEvent('turn-start'), turnId: 'turn-a' })
    noteAgentHookEvent({ ...hookEvent('turn-end'), turnId: 'turn-a' })
    // Claude names the turn that ran when it took the Enter.
    noteAgentHookEvent({ ...hookEvent('turn-start'), turnId: 'turn-a' })
    expect(state()).toBe('running')
    noteAgentHookEvent({ ...hookEvent('turn-end'), turnId: 'turn-b' })
    expect(state()).toBe('waitingForInput')
    expect(canAgentReceivePrompt(PTY)).toBe(true)
  })

  it('says what an interrupt would stop: a turn or its question, never a compaction or an agent at its prompt', () => {
    expect(machine.interruptible(PTY)).toBeNull()
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('session-start'))
    expect(machine.interruptible(PTY)).toBeNull()
    noteAgentHookEvent(hookEvent('turn-start'))
    expect(machine.interruptible(PTY)).toBe('turn')
    noteAgentHookEvent(hookEvent('permission-wait'))
    expect(machine.interruptible(PTY)).toBe('question')
    noteAgentHookEvent(hookEvent('turn-resume'))
    noteAgentHookEvent({ ...hookEvent('activity'), compacting: true })
    expect(machine.interruptible(PTY)).toBeNull()
    noteAgentHookEvent({ ...hookEvent('activity'), compacting: false })
    noteAgentHookEvent(hookEvent('turn-end'))
    expect(machine.interruptible(PTY)).toBeNull()
  })

  it('shows a resumed launch as waiting while lifecycle hooks control prompt delivery', () => {
    machine.notePresence(PTY, true, true, 'codex')
    expect(state()).toBe('notRunning')
    machine.noteResumedSession(PTY, 'codex')
    expect(state()).toBe('waitingForInput')
    expect(machine.resumeObserved(PTY)).toBe(true)
    machine.notePresence(PTY, true, false, 'codex')
    expect(canAgentReceivePrompt(PTY)).toBe(false)
    expect(notify).not.toHaveBeenCalled()
    noteAgentHookEvent(hookEvent('permission-wait', 'codex'))
    machine.noteResumedSession(PTY, 'codex')
    expect(state()).toBe('waitingForInput')
    expect(machine.resumeObserved(PTY)).toBe(false)
    expect(canAgentReceivePrompt(PTY)).toBe(false)
  })

  it('turn-start → running immediately; turn-end → waitingForInput + notification', () => {
    noteAgentPresence(PTY, true)
    expect(state()).toBe('waitingForInput')

    noteAgentHookEvent(hookEvent('turn-start'))
    expect(state()).toBe('running')

    noteAgentHookEvent(hookEvent('turn-end'))
    // Authoritative event: flips immediately, no settle window.
    expect(state()).toBe('waitingForInput')
    expect(notify).toHaveBeenCalledTimes(1)
    expect(notify).toHaveBeenCalledWith(
      expect.objectContaining({ title: 'Claude Code needs input' }),
    )
  })

  it.each([
    ['automatic', 'running'],
    ['manual', 'waitingForInput'],
    ['unknown', 'running'],
  ] as const)('Codex config=%s gives %s', (approvalMode, expected) => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('turn-start', 'codex'))
    noteAgentHookEvent({ ...hookEvent('permission-check', 'codex'), approvalMode })
    expect(state()).toBe(expected)
    expect(canAgentReceivePrompt(PTY)).toBe(false)
    expect(notify).toHaveBeenCalledTimes(expected === 'waitingForInput' ? 1 : 0)
    if (expected === 'waitingForInput') {
      expect(notify).toHaveBeenCalledWith(expect.objectContaining({ title: 'Codex needs permission' }))
    }
    noteAgentHookEvent(hookEvent('turn-end', 'codex'))
    expect(state()).toBe('waitingForInput')
    expect(canAgentReceivePrompt(PTY)).toBe(true)
  })

  it('a manual approval config only applies to the CLI it was read for', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('turn-start'))
    noteAgentHookEvent({ ...hookEvent('permission-check'), approvalMode: 'manual' })
    expect(state()).toBe('running')
    expect(notify).not.toHaveBeenCalled()
  })

  it('ignores approval and resume events arriving after their turn ended', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent({ ...hookEvent('turn-start', 'codex'), turnId: 'turn-a' })
    noteAgentHookEvent({ ...hookEvent('turn-end', 'codex'), turnId: 'turn-a' })
    for (const kind of ['permission-check', 'permission-wait', 'turn-resume'] as const) {
      noteAgentHookEvent({ ...hookEvent(kind, 'codex'), turnId: 'turn-a' })
      expect(state()).toBe('waitingForInput')
      expect(canAgentReceivePrompt(PTY)).toBe(true)
    }
    expect(notify).toHaveBeenCalledTimes(1)
  })

  it('a permission check cannot overwrite a confirmed human wait', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('turn-start'))
    noteAgentHookEvent(hookEvent('permission-wait'))
    noteAgentHookEvent(hookEvent('permission-check'))
    expect(state()).toBe('waitingForInput')
    expect(canAgentReceivePrompt(PTY)).toBe(false)
    expect(notify).toHaveBeenCalledTimes(1)
  })

  it.each([['codex', false], ['opencode', false], ['claude-code', true], ['pi', true]] as const)('%s: a session report alone puts it at its prompt: %s', (agentId, atPrompt) => {
    // Codex and OpenCode report a session with the prompt that opened it: a
    // queued prompt typed then would land in that turn.
    let time = 0
    const machine = createAgentStatusMachine(() => {}, () => time)
    machine.notePresence(PTY, true, false, agentId)
    machine.noteHookEvent({ terminalId: PTY, agentId, kind: 'session-start', sessionId: 's', raw: {} })
    expect(machine.canReceivePrompt(PTY)).toBe(atPrompt)
    // No turn came of it: at its prompt after all.
    time = AGENT_BOOT_MS
    expect(machine.canReceivePrompt(PTY)).toBe(true)
    machine.noteHookEvent({ terminalId: PTY, agentId, kind: 'session-start', sessionId: 's', raw: {} })
    machine.noteHookEvent({ terminalId: PTY, agentId, kind: 'turn-start', sessionId: 's', raw: {} })
    machine.noteHookEvent({ terminalId: PTY, agentId, kind: 'turn-end', sessionId: 's', raw: {} })
    expect(machine.canReceivePrompt(PTY)).toBe(true)
  })

  it('a deferred session-start cannot idle a permission check that arrived first', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('permission-check', 'codex'))
    noteAgentHookEvent(hookEvent('session-start', 'codex'))
    expect(state()).toBe('running')
    expect(canAgentReceivePrompt(PTY)).toBe(false)
    expect(notify).not.toHaveBeenCalled()
  })

  it('ignores a late turn-end from the turn replaced by an in-flight follow-up', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent({ ...hookEvent('turn-start', 'codex'), turnId: 'turn-a' })
    noteAgentHookEvent({ ...hookEvent('turn-start', 'codex'), turnId: 'turn-b' })

    noteAgentHookEvent({ ...hookEvent('turn-end', 'codex'), turnId: 'turn-a' })
    expect(state()).toBe('running')
    expect(notify).not.toHaveBeenCalled()

    noteAgentHookEvent({ ...hookEvent('turn-end', 'codex'), turnId: 'turn-b' })
    expect(state()).toBe('waitingForInput')
    expect(notify).toHaveBeenCalledTimes(1)
  })

  it('presence without turn events shows waitingForInput and never notifies', () => {
    // Presence is hook-anchored daemon-side (the agent's first post registers
    // its pid), so present-with-no-TURN-events is a registered agent between
    // prompts: parked on waitingForInput — no false running, no notifications.
    noteAgentPresence(PTY, true)
    expect(state()).toBe('waitingForInput')
    noteAgentPresence(PTY, true) // more 1 Hz scan ticks
    expect(state()).toBe('waitingForInput')
    expect(notify).not.toHaveBeenCalled()

    // The scan's falling edge still resolves its end honestly.
    noteAgentPresence(PTY, false)
    expect(state()).toBe('finished')
  })

  it('process-only presence (hooks silent) is present but neither waiting nor prompt-ready', () => {
    // codex/opencode are opened from their foreground process. With
    // their hooks off, no turn event ever arrives, so idle is unknowable.
    noteAgentPresence(PTY, true, true)
    expect(state()).toBe('notRunning')
    expect(canAgentReceivePrompt(PTY)).toBe(false)
    noteAgentPresence(PTY, true, true) // more scan ticks
    expect(canAgentReceivePrompt(PTY)).toBe(false)

    // Its first hook proves it: the normal hook FSM takes over.
    noteAgentHookEvent(hookEvent('turn-start', 'codex'))
    expect(state()).toBe('running')
    noteAgentHookEvent(hookEvent('turn-end', 'codex'))
    expect(state()).toBe('waitingForInput')
    expect(canAgentReceivePrompt(PTY)).toBe(true)
    noteAgentPresence(PTY, true, true) // a lagging process-only tick keeps the proof
    expect(canAgentReceivePrompt(PTY)).toBe(true)

    // A relaunch starts unproven again.
    noteAgentPresence(PTY, false)
    noteAgentPresence(PTY, true, true)
    expect(canAgentReceivePrompt(PTY)).toBe(false)
  })

  it('an agent no hook has spoken for is not at its prompt while it hides the cursor', () => {
    let clock = 0
    const booting = createAgentStatusMachine(() => {}, () => clock)
    // Shown until the TUI takes over: too early to mean its input.
    booting.notePresence(PTY, true, true, 'opencode', true, true)
    clock = AGENT_BOOT_MS
    booting.notePresence(PTY, true, true, 'opencode', true, false)
    expect(booting.status(PTY)).toBe('notRunning')
    expect(booting.canReceivePrompt(PTY)).toBe(false)
    clock += 1_000
    booting.notePresence(PTY, true, true, 'opencode', true, true)
    expect(booting.canReceivePrompt(PTY)).toBe(true)
  })

  it('an agent no hook has spoken for is at its prompt once up AGENT_BOOT_MS with hooks that report', () => {
    // Codex and OpenCode send no hook until their first prompt: every agent
    // takes prompts the same way once open, its hooks confirming the turn.
    let clock = 0
    const booting = createAgentStatusMachine(() => {}, () => clock)
    booting.notePresence(PTY, true, true, 'codex', true)
    expect(booting.status(PTY)).toBe('notRunning')
    expect(booting.canReceivePrompt(PTY)).toBe(false)
    clock = AGENT_BOOT_MS
    booting.notePresence(PTY, true, true, 'codex', true)
    expect(booting.status(PTY)).toBe('waitingForInput')
    expect(booting.canReceivePrompt(PTY)).toBe(true)

    // Drawing hides the cursor for a moment: still at its prompt.
    booting.notePresence(PTY, true, true, 'codex', true, false)
    expect(booting.canReceivePrompt(PTY)).toBe(true)

    // Hooks that cannot report (off, untrusted) never allow typing.
    booting.notePresence(PTY, true, true, 'codex', false)
    expect(booting.status(PTY)).toBe('notRunning')
    expect(booting.canReceivePrompt(PTY)).toBe(false)

    // A relaunch boots again.
    booting.notePresence(PTY, false, true, null)
    booting.notePresence(PTY, true, true, 'codex', true)
    expect(booting.canReceivePrompt(PTY)).toBe(false)
  })



  it('session-end acts like turn-end for state but stays silent', () => {
    noteAgentPresence(PTY, true)
    expect(canAgentReceivePrompt(PTY)).toBe(true)
    noteAgentHookEvent(hookEvent('turn-start'))
    expect(state()).toBe('running')
    expect(canAgentReceivePrompt(PTY)).toBe(false)

    noteAgentHookEvent(hookEvent('session-end')) // e.g. /clear mid-turn
    expect(state()).toBe('waitingForInput')
    expect(canAgentReceivePrompt(PTY)).toBe(true)
    expect(notify).not.toHaveBeenCalled()
  })

  it('a new session-start resets to idle silently', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('turn-start'))
    noteAgentHookEvent({ ...hookEvent('session-start'), sessionId: 'session-2' })
    expect(state()).toBe('waitingForInput')
    expect(notify).not.toHaveBeenCalled()
  })

  it('a deferred session-start for the active session cannot overwrite its running turn', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('turn-start', 'codex'))
    noteAgentHookEvent(hookEvent('session-start', 'codex'))
    expect(state()).toBe('running')
  })

  it('permission-wait mid-turn → waitingForInput + "needs permission" notification', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('turn-start'))
    expect(state()).toBe('running')

    noteAgentHookEvent({ ...hookEvent('permission-wait'), permission: 'Claude needs your permission' })
    expect(state()).toBe('waitingForInput')
    expect(canAgentReceivePrompt(PTY)).toBe(false)
    expect(notify).toHaveBeenCalledTimes(1)
    expect(notify).toHaveBeenCalledWith(
      expect.objectContaining({
        title: 'Claude Code needs permission',
        body: 'Claude needs your permission',
      }),
    )
  })

  it('permission notification body comes from the event permission', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('turn-start', 'codex'))
    noteAgentHookEvent({ ...hookEvent('permission-wait', 'codex'), permission: 'touch x' })
    expect(notify).toHaveBeenCalledWith(expect.objectContaining({ body: 'touch x' }))

    // Missing detail falls back to a generic line rather than an empty body.
    noteAgentHookEvent(hookEvent('turn-start', 'opencode'))
    noteAgentHookEvent(hookEvent('permission-wait', 'opencode', {}))
    expect(notify).toHaveBeenLastCalledWith(
      expect.objectContaining({ body: 'Waiting for your approval.' }),
    )
  })

  it('turn-resume flips back to running silently; ask → resume → ask notifies per ask', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('turn-start'))
    noteAgentHookEvent(hookEvent('permission-wait'))
    expect(state()).toBe('waitingForInput')
    expect(notify).toHaveBeenCalledTimes(1)

    noteAgentHookEvent(hookEvent('turn-resume'))
    expect(state()).toBe('running')
    expect(notify).toHaveBeenCalledTimes(1) // resume is silent

    noteAgentHookEvent(hookEvent('permission-wait'))
    expect(state()).toBe('waitingForInput')
    expect(notify).toHaveBeenCalledTimes(2) // a NEW approval is due
  })

  it('submitting a permission answer resumes immediately, before PostToolUse', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('turn-start', 'codex'))
    noteAgentHookEvent(hookEvent('permission-wait', 'codex'))
    expect(state()).toBe('waitingForInput')

    noteAgentInputSubmitted(PTY)
    expect(state()).toBe('running')
  })

  it('Codex PreToolUse keeps the sidebar running for an approved bash command', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('turn-start', 'codex'))
    noteAgentHookEvent(hookEvent('permission-wait', 'codex'))
    expect(state()).toBe('waitingForInput')

    noteAgentHookEvent(hookEvent('turn-resume', 'codex', { hook_event_name: 'PreToolUse' }))
    expect(state()).toBe('running')

    noteAgentPresence(PTY, true)
    expect(state()).toBe('running')
  })

  it('a runtime-recovered interrupt ends the turn silently', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('turn-start', 'claude-code'))
    expect(state()).toBe('running')

    noteAgentHookEvent({ ...hookEvent('turn-end', 'claude-code'), interrupted: true })
    expect(state()).toBe('waitingForInput')
    expect(notify).not.toHaveBeenCalled()
  })

  it('repeated permission-wait without a resume does not re-notify', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('turn-start'))
    noteAgentHookEvent(hookEvent('permission-wait'))
    noteAgentHookEvent(hookEvent('permission-wait'))
    expect(notify).toHaveBeenCalledTimes(1)
  })

  it('turn-end after a denied permission does not double-notify', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('turn-start'))
    noteAgentHookEvent(hookEvent('permission-wait'))
    expect(notify).toHaveBeenCalledTimes(1)

    // Denial produces no turn-resume — the turn just ends. State is already
    // waitingForInput, so the transition gate swallows the second ping.
    noteAgentHookEvent(hookEvent('turn-end'))
    expect(state()).toBe('waitingForInput')
    expect(notify).toHaveBeenCalledTimes(1)
  })

  it('the 1 Hz presence tick cannot flip a blocked turn back to running', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('turn-start'))
    noteAgentHookEvent(hookEvent('permission-wait'))
    expect(state()).toBe('waitingForInput')

    noteAgentPresence(PTY, true) // next scan tick while still blocked
    expect(state()).toBe('waitingForInput')
    expect(notify).toHaveBeenCalledTimes(1)
  })

  it('presence loss mid-turn → finished, and the turn state dies with the process', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('turn-start'))
    expect(state()).toBe('running')

    noteAgentPresence(PTY, false)
    expect(state()).toBe('finished')
    // A relaunch must start idle, not resurrect the dead turn.
    noteAgentPresence(PTY, true)
    expect(state()).toBe('waitingForInput')
  })

  it('hook events arriving before the 1 Hz presence scan do not flip state early', () => {
    noteAgentHookEvent(hookEvent('session-start'))
    noteAgentHookEvent(hookEvent('turn-start'))
    expect(state()).toBe('notRunning') // presence is authoritative for existence

    noteAgentPresence(PTY, true)
    expect(state()).toBe('running') // the pending turn surfaces with presence
  })

  it('forgetAgentTracker drops the FSM memory — a re-registered terminal starts fresh', () => {
    noteAgentPresence(PTY, true)
    noteAgentHookEvent(hookEvent('turn-start'))
    expect(state()).toBe('running')

    forgetAgentTracker(PTY)
    // Same pty id reused: the in-flight turn is gone — presence alone reads
    // idle, and the fresh-launch flip stays silent.
    noteAgentPresence(PTY, true)
    expect(state()).toBe('waitingForInput')
    expect(notify).not.toHaveBeenCalled()
  })
})
