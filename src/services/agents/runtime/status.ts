// The terminal agents' status state machine, driven only by hook events and
// pid presence. There is no screen scraping.
//
// Hook events move a terminal between running and waiting: turn-start runs,
// turn-end waits and asks for attention, session-end waits silently (the
// process may keep running after /clear), permission-wait (a confirmed human
// prompt) waits and asks for permission, turn-resume runs again silently. A
// permission-check is not proof a human must answer (an automatic reviewer or
// another hook may resolve it): the turn keeps running, unless the CLI's
// resolved config says approvals are manual (Codex). For CLIs with no
// approval-reply hook, runtime PTY input (input-submit) supplies the earlier
// resume edge on the same ordered stream. The events are authoritative, so no
// settle timer.
//
// What runs beside the turn is kept apart from it: commands and agents left in
// the background, and what an agent this one started asks the person. Neither
// makes the turn run, so a prompt goes out between turns while they work, and
// a question of theirs that was answered leaves the turn as it was.
//
// An ended turn stays ended for whatever its CLI reports late; only a tool
// that starts in it (a stop hook of the person's sent the agent on) opens it
// again, and nothing does after an interrupt.
//
// Presence stays authoritative for existence. It is hook-anchored: the pid a
// hook post proved is registered (presence.ts) and its liveness is checked on
// each activity scan. Hooks cannot report a crash or exit (codex never fires
// SessionEnd), so notRunning and finished come from presence's falling edge.
//
// Before its first hook an agent is known only by its process: starting,
// then at its prompt once it has been up AGENT_BOOT_MS with hooks that will
// report its turns (some CLIs send no hook until their first prompt) and shows
// the cursor: a TUI still starting, or in a menu, hides it and loses what is
// typed.

import { AGENT_APPROVAL_DETECTION, AGENT_HOOK_SPECS, type AgentActivity, type AgentApprovalMode, type AgentHookEvent, type AgentId, type AgentStatus, toolName } from '../contract'

export interface StatusSignals {
  /** The agent is present in the terminal. */
  present: boolean
  /** It was present on the previous observation (the finished edge). */
  wasPresent: boolean
  /** A turn is in flight (turn-start seen more recently than a turn-end). */
  active: boolean
  /** Only 'waiting' proves that a human response is needed. */
  permission?: 'checking' | 'waiting' | null
  /** Its context is being compacted: at work, also between turns. */
  compacting?: boolean
  /** Present only by foreground process name: no hook has spoken for this
   *  launch, so idle vs busy is unknown. */
  processOnly?: boolean
  /** Up for AGENT_BOOT_MS with hooks that will report, and its cursor was
   *  shown since: a process-only agent is at its prompt. */
  booted?: boolean
}

/** How long an agent no hook has spoken for must be up before it counts as
 *  at its prompt; also the most a turn-start follows a session reported with
 *  a prompt. */
export const AGENT_BOOT_MS = 3_000

export function resolveAgentStatus(s: StatusSignals): AgentStatus {
  if (!s.present && s.wasPresent) return 'finished'
  if (!s.present) return 'notRunning'
  if (s.processOnly) return s.booted ? 'waitingForInput' : 'notRunning'
  if (s.permission === 'waiting') return 'waitingForInput'
  if (s.active || s.compacting) return 'running'
  return 'waitingForInput'
}

export interface AgentStatusChange {
  terminalId: string
  status: AgentStatus
  previous: AgentStatus
  agentId: AgentId | null
  /** Set when the change should reach the user: a turn ended or the agent, or
   *  one it started, blocked on a permission (then `permission` says what it
   *  asks). The latter also when it already waited at its prompt: `status` is
   *  then `previous`. */
  attention?: { permission?: string }
}

interface Tracker {
  present: boolean
  wasPresent: boolean
  /** A hook proved lifecycle state for this launch. */
  lifecycleKnown: boolean
  /** A deliberate resume identified its saved session. For display only. */
  resumeObserved?: true
  /** When the process was first seen present. */
  presentSince?: number
  /** It sends no hook until its first prompt, which its hooks will report. */
  bootsSilently?: boolean
  /** Its cursor was shown once it had been up AGENT_BOOT_MS. Kept: a TUI
   *  hides the cursor for a moment whenever it draws. */
  inputShown?: boolean
  /** Current CLI session; a replayed session-start of the same session must
   *  not overwrite a turn event that already arrived. */
  sessionId: string | null
  agentId: AgentId | null
  activeTurnId: string | null
  /** turn-start seen more recently than turn-end/session-end. */
  turnActive: boolean
  /** Only 'waiting' proves that a human response is needed. */
  permission: 'checking' | 'waiting' | null
  /** The agent this one started that asks, when it is not the turn. */
  askedBy: string | null
  /** Config fallback for an ambiguous permission-check. */
  approvalMode?: AgentApprovalMode
  /** When a CLI that reports nothing until a prompt reported its session: the
   *  prompt's turn-start follows, so it is not at its prompt. */
  sessionReportedAt?: number
  /** The tool calls running, oldest first. */
  tools: Map<string, { name: string; input: unknown }>
  /** What calls left running, by its id, oldest first. */
  background: Map<string, BackgroundWork>
  /** Agents it started that ended. */
  endedAgents: Set<string>
  /** The agents that worked when the last turn ended, and those heard of
   *  since; null while the CLI never said. */
  workingAgents: Set<string> | null
  compacting: boolean
  /** The turn failed or was interrupted: said before it ended, kept after. */
  error: string | null
  interrupted: boolean
  /** The turn is a compaction the person asked for, and nothing else. */
  onlyCompacts: boolean
  /** What an unanswered permission-check asked for. */
  asked?: string
  /** Rejects late lifecycle events from the last completed turn. */
  endedTurnId: string | null
  status: AgentStatus
  /** A person was asked when the status was last published. */
  asking: boolean
}

/** `AgentActivity` as the machine knows it: a tool with its raw input. */
export type AgentStatusActivity =
  | Exclude<AgentActivity, { kind: 'tool' }>
  | { kind: 'tool'; name: string; input: unknown }

/** What a call left running in the background. */
interface BackgroundWork {
  callId?: string
  agent?: true
  name: string
  input: unknown
  startedAt: string
}

export interface AgentStatusMachine {
  /** True when what the agent does, also in the background, changed. */
  noteHookEvent(event: AgentHookEvent): boolean
  activity(terminalId: string): AgentStatusActivity | null
  /** The commands that run on in the background. */
  background(terminalId: string): Array<{ id: string; name: string; input: unknown; startedAt: string }>
  /** The agent's calls that run, each with whether it does so in the
   *  background. */
  runningCalls(terminalId: string): Map<string, boolean>
  /** Whether an agent this one started is known to have ended; `startedAt`:
   *  when (epoch ms). Its session store says the rest. */
  subagentEnded(terminalId: string, id: string, startedAt: number): boolean
  /** A deliberate resume opened its exact saved session. */
  noteResumedSession(terminalId: string, agentId: AgentId): void
  clearResumeObservation(terminalId: string): void
  resumeObserved(terminalId: string): boolean
  /** Presence from an activity scan. `processOnly`: seen only as the
   *  foreground process, no hook-registered pid. `bootsSilently`: its hooks are
   *  installed and trusted, so a prompt it takes will be reported.
   *  `readsInput`: its TUI shows the cursor and takes pastes. */
  notePresence(terminalId: string, present: boolean, processOnly: boolean, agentId: AgentId | null, bootsSilently?: boolean, readsInput?: boolean): void
  status(terminalId: string): AgentStatus
  agentId(terminalId: string): AgentId | null
  present(terminalId: string): boolean
  /** At its normal prompt: proven by a hook, or booted with no hook yet.
   *  Excludes a mid-turn permission prompt even though both show as waiting. */
  canReceivePrompt(terminalId: string): boolean
  /** What an interrupt would stop; null while it is at its prompt, starts or
   *  only compacts. */
  interruptible(terminalId: string): 'turn' | 'question' | null
  forget(terminalId: string): void
}

const PERMISSION_BODY_MAX = 120

const startOf = (time: number): string => new Date(time).toISOString()

/** What the agent asks to do, as its hook spec extracted it. */
function permissionBody(asked: string | undefined): string {
  const text = asked ?? 'Waiting for your approval.'
  return text.length > PERMISSION_BODY_MAX ? `${text.slice(0, PERMISSION_BODY_MAX - 1)}…` : text
}

/** A human answers what is asked: confirmed, or a check from a CLI whose
 *  config says so. */
const waits = (t: Tracker): boolean => t.permission === 'waiting' || (t.permission === 'checking' && t.approvalMode === 'manual'
  && !!t.agentId && AGENT_APPROVAL_DETECTION[t.agentId].source === 'config')

const answered = (t: Tracker): void => {
  t.permission = null
  t.askedBy = null
}

/** The process, or its session, is gone and what it ran with it. */
const forgetBackground = (t: Tracker): void => {
  t.background.clear()
  t.endedAgents.clear()
  t.workingAgents = null
}

/** What a turn did and how it ended, forgotten as the next one starts. */
const idle = (t: Tracker): void => {
  t.tools.clear()
  t.compacting = false
  t.error = null
  t.interrupted = false
  t.onlyCompacts = false
}

function activityOf(t: Tracker): AgentStatusActivity | null {
  // The question is what the person sees, not what runs under it.
  if (waits(t)) return { kind: 'asking', message: permissionBody(t.asked) }
  if (t.compacting || t.onlyCompacts) return { kind: 'compacting' }
  if (t.turnActive) {
    const tool = [...t.tools.values()].at(-1)
    return tool ? { kind: 'tool', ...tool } : null
  }
  if (t.error !== null) return { kind: 'failed', message: t.error }
  return t.interrupted ? { kind: 'interrupted' } : null
}

export function createAgentStatusMachine(onChange: (change: AgentStatusChange) => void, now: () => number = () => Date.now()): AgentStatusMachine {
  const trackers = new Map<string, Tracker>()
  const booted = (t: Tracker): boolean => !!t.bootsSilently && !!t.inputShown

  const trackerFor = (terminalId: string): Tracker => {
    let t = trackers.get(terminalId)
    if (!t) {
      t = {
        present: false,
        wasPresent: false,
        lifecycleKnown: false,
        sessionId: null,
        agentId: null,
        activeTurnId: null,
        turnActive: false,
        permission: null,
        askedBy: null,
        background: new Map(),
        endedAgents: new Set(),
        workingAgents: null,
        tools: new Map(),
        compacting: false,
        error: null,
        interrupted: false,
        onlyCompacts: false,
        endedTurnId: null,
        status: 'notRunning',
        asking: false,
      }
      trackers.set(terminalId, t)
    }
    return t
  }

  /** Publish status and the handoff from a resume hint to real lifecycle
   *  state. A repeated permission wait still cannot ask twice. */
  const recompute = (terminalId: string, attention?: AgentStatusChange['attention'], resumeChanged = false): void => {
    const t = trackers.get(terminalId)
    if (!t) return
    const asks = waits(t)
    const asksNow = asks && !t.asking && attention?.permission !== undefined
    t.asking = asks
    const status = resolveAgentStatus({
      present: t.present,
      wasPresent: t.wasPresent,
      active: t.turnActive,
      permission: asks ? 'waiting' : t.permission,
      compacting: t.compacting,
      processOnly: !t.lifecycleKnown && !t.resumeObserved,
      booted: booted(t),
    })
    if (t.status === status && !resumeChanged && !asksNow) return
    const previous = t.status
    t.status = status
    onChange({
      terminalId,
      status,
      previous,
      agentId: t.agentId,
      ...(attention && status === 'waitingForInput' ? { attention } : {}),
    })
  }

  const inputSubmitted = (terminalId: string): void => {
    // Claude and Codex expose no "approval answered" hook: their next
    // hook is PostToolUse, after the approved tool finished. The Enter the
    // runtime observed is the earlier resume edge, including a human response
    // to an ambiguous permission-check; a denial also resumes the agent while
    // it processes the answer.
    const t = trackers.get(terminalId)
    if (!t?.permission) return
    if (!t.askedBy) t.turnActive = true
    answered(t)
    recompute(terminalId)
  }

  /** What an agent this one started says: it works on, asks, or ended. */
  const noteSubagent = (t: Tracker, event: AgentHookEvent, { id, started, done }: NonNullable<AgentHookEvent['subagent']>): void => {
    if (done) {
      t.endedAgents.add(id)
      t.workingAgents?.delete(id)
      t.background.delete(id)
    } else if (started) {
      t.endedAgents.delete(id)
      t.workingAgents?.add(id)
    }
    if (event.kind === 'permission-check') {
      // One question at a time is on the screen.
      if (t.permission) return
      t.permission = 'checking'
      t.askedBy = id
      t.approvalMode = event.approvalMode
      t.asked = event.permission
      recompute(event.terminalId, { permission: permissionBody(event.permission) })
    } else if (t.askedBy === id) {
      // It goes on, or ended: its question was answered.
      answered(t)
      recompute(event.terminalId)
    }
  }

  const note = (t: Tracker, event: AgentHookEvent): void => {
    // Metadata and delayed child or previous-session hooks cannot end or
    // block the current turn. Session and turn starts are the identity
    // boundaries.
    if (event.kind !== 'session-start' && event.kind !== 'turn-start' && event.kind !== 'session-title') {
      if (t.agentId && t.agentId !== event.agentId) return
      if (t.sessionId && event.sessionId && t.sessionId !== event.sessionId) return
      if (t.activeTurnId && event.turnId && t.activeTurnId !== event.turnId) return
      if (event.turnId && event.turnId === t.endedTurnId) {
        const goesOn = event.kind === 'turn-resume' && event.tool && !event.tool.done && !t.interrupted
        // The CLI confirms the question of an agent that works on.
        const confirms = event.kind === 'permission-wait' && t.askedBy !== null
        if (!goesOn && !confirms) return
        if (goesOn) t.endedTurnId = null
      }
    }
    if (event.subagent) {
      if (t.agentId === event.agentId) noteSubagent(t, event, event.subagent)
      return
    }
    // Esc cancels what no hook ends; a turn's interrupt has its hook, also
    // when the CLI compacts in a turn.
    if (event.kind === 'input-cancel') {
      if (!t.compacting || t.turnActive) return
      t.compacting = false
      t.onlyCompacts = false
      t.interrupted = true
      recompute(event.terminalId)
      return
    }
    t.agentId = event.agentId
    t.lifecycleKnown = true
    if (event.kind === 'session-title') return
    const resumeChanged = t.resumeObserved === true
    t.resumeObserved = undefined
    const update = (attention?: AgentStatusChange['attention']) => recompute(event.terminalId, attention, resumeChanged)
    t.sessionId ??= event.sessionId
    t.sessionReportedAt = undefined
    // What the turn does, ahead of the edge it may bring with it.
    if (event.kind === 'turn-start') {
      // A CLI may say again that a running turn runs. Another turn: the end of
      // the last one never came.
      if (!t.turnActive || (event.turnId && t.activeTurnId && event.turnId !== t.activeTurnId)) idle(t)
    } else if (event.kind === 'turn-resume' || event.kind === 'permission-wait') {
      t.error = null
      t.interrupted = false
    }
    if (event.tool) {
      t.onlyCompacts = false
      const { id, name, done, background } = event.tool
      const input = event.tool.input ?? t.tools.get(id)?.input
      if (!done) t.tools.set(id, { name, input })
      else {
        t.tools.delete(id)
        for (const [task, work] of t.background) if (work.callId === id) t.background.delete(task)
        if (background && !t.endedAgents.has(background.id)) {
          if (background.agent) t.workingAgents?.add(background.id)
          t.background.set(background.id, { callId: id, name, input, startedAt: startOf(now()), ...(background.agent ? { agent: true } : {}) })
        }
      }
    }
    for (const task of event.backgroundEnded ?? []) {
      t.background.delete(task)
      if (t.workingAgents?.delete(task)) t.endedAgents.add(task)
    }
    // A new compaction: how what came before it ended is old news.
    if (event.compacting) {
      t.error = null
      t.interrupted = false
      if (!t.turnActive) t.onlyCompacts = true
    }
    if (event.compacting !== undefined) t.compacting = event.compacting
    if (event.compactionError !== undefined && t.compacting) {
      t.compacting = false
      t.onlyCompacts = false
      t.error = event.compactionError
    }
    if (event.error !== undefined) t.error = event.error
    if (event.interrupted) t.interrupted = true
    switch (event.kind) {
      case 'activity':
        // Over with it, unless the CLI runs it as a turn, which ends itself.
        if (event.compacting === false && !t.turnActive) t.onlyCompacts = false
        recompute(event.terminalId)
        break
      case 'input-submit':
        inputSubmitted(event.terminalId)
        if (resumeChanged) update()
        break
      case 'turn-start':
        t.sessionId = event.sessionId
        // Claude names a prompt entered as a turn ends after that turn: its own
        // has an id not known yet, and any end is its.
        t.activeTurnId = event.turnId && event.turnId !== t.endedTurnId ? event.turnId : null
        t.endedTurnId = null
        t.turnActive = true
        if (!t.askedBy) t.permission = null
        update()
        break
      case 'turn-resume':
        t.turnActive = true
        t.activeTurnId ??= event.turnId ?? null
        if (!t.askedBy) t.permission = null
        update()
        break
      case 'turn-end': {
        // Also lands after a denied permission: the status already waits
        // then, so the transition gate swallows a second notification.
        t.endedTurnId = event.turnId ?? t.activeTurnId
        t.activeTurnId = null
        t.turnActive = false
        if (event.commandsRunOn) {
          for (const [callId, { name, input }] of t.tools) {
            if (toolName(name) === 'Bash') t.background.set(callId, { callId, name, input, startedAt: startOf(now()) })
          }
        }
        if (event.background) {
          const still = new Map(event.background.map((work) => [work.id, work]))
          for (const task of t.background.keys()) if (!still.has(task)) t.background.delete(task)
          for (const { id, agent, input } of still.values()) {
            if (!t.background.has(id)) t.background.set(id, { name: agent ? 'Agent' : 'Bash', input, startedAt: startOf(now()), ...(agent ? { agent } : {}) })
          }
          t.workingAgents = new Set(event.background.flatMap(({ id, agent }) => agent ? [id] : []))
          if (t.askedBy && !t.workingAgents.has(t.askedBy)) t.askedBy = null
        }
        if (!t.askedBy) t.permission = null
        t.tools.clear()
        t.compacting = false
        // An interrupted turn is silent: the user is already at the terminal.
        // So is a compaction: no work of the agent's finished.
        const silent = event.silent || t.interrupted || t.onlyCompacts
        t.onlyCompacts = false
        update(silent ? undefined : {})
        break
      }
      case 'session-end':
        t.activeTurnId = null
        t.turnActive = false
        answered(t)
        idle(t)
        update()
        break
      case 'session-start':
        // Codex defers SessionStart until the first prompt and posts it
        // separately from UserPromptSubmit. If the prompt won that race, a
        // SessionStart of the same session only confirms identity.
        if (t.sessionId === event.sessionId && t.turnActive) break
        if (!AGENT_HOOK_SPECS[event.agentId].reportsAtLaunch) t.sessionReportedAt = now()
        if (t.sessionId !== event.sessionId) {
          t.endedTurnId = null
          idle(t)
        }
        t.tools.clear()
        t.sessionId = event.sessionId
        t.activeTurnId = null
        t.turnActive = false
        answered(t)
        update()
        break
      case 'permission-check':
        // Keep the turn busy, also when the approval hook is the first
        // event seen. Never downgrade a confirmed human wait to an ambiguous
        // check (parallel tool calls can emit both).
        t.turnActive = true
        t.activeTurnId ??= event.turnId ?? null
        if (t.permission !== 'waiting') t.permission = 'checking'
        t.askedBy = null
        t.approvalMode = event.approvalMode
        t.asked = event.permission
        update({ permission: permissionBody(event.permission) })
        break
      case 'permission-wait': {
        if (!t.askedBy) {
          t.turnActive = true
          t.activeTurnId ??= event.turnId ?? null
        }
        // It may confirm a check, which said what for in the words of the call.
        if (t.permission !== 'checking') t.asked = event.permission
        t.asked ??= event.permission
        t.permission = 'waiting'
        update({ permission: permissionBody(t.asked) })
        break
      }
    }
  }

  return {
    noteResumedSession(terminalId, agentId) {
      const t = trackers.get(terminalId)
      if (!t?.present || t.lifecycleKnown || t.agentId !== agentId) return
      t.resumeObserved = true
      recompute(terminalId)
    },
    clearResumeObservation(terminalId) {
      const t = trackers.get(terminalId)
      if (!t?.resumeObserved) return
      t.resumeObserved = undefined
      recompute(terminalId)
    },
    resumeObserved: (terminalId) => trackers.get(terminalId)?.resumeObserved === true,
    noteHookEvent(event) {
      const t = trackerFor(event.terminalId)
      const does = () => JSON.stringify([activityOf(t), [...t.background], [...t.endedAgents]])
      const before = does()
      note(t, event)
      return does() !== before
    },

    activity: (terminalId) => {
      const t = trackers.get(terminalId)
      return t ? activityOf(t) : null
    },
    background: (terminalId) => [...trackers.get(terminalId)?.background ?? []]
      .flatMap(([id, { agent, name, input, startedAt }]) => agent ? [] : [{ id, name, input, startedAt }]),
    runningCalls: (terminalId) => {
      const t = trackers.get(terminalId)
      return new Map<string, boolean>(t ? [
        ...[...t.tools.keys()].map((id) => [id, false] as const),
        ...[...t.background.values()].flatMap(({ callId }) => callId ? [[callId, true] as const] : []),
      ] : [])
    },
    subagentEnded(terminalId, id, startedAt) {
      const t = trackers.get(terminalId)
      // One of an earlier launch died with it.
      if (!t?.present || startedAt < (t.presentSince ?? 0) - 1_000 || t.endedAgents.has(id)) return true
      return t.workingAgents !== null && !t.workingAgents.has(id)
    },

    notePresence(terminalId, present, processOnly, agentId, bootsSilently = false, readsInput = true) {
      const t = trackerFor(terminalId)
      t.bootsSilently = bootsSilently
      t.wasPresent = t.present
      t.present = present
      if (present && !t.wasPresent) t.presentSince = now()
      if (readsInput && t.presentSince !== undefined && now() - t.presentSince >= AGENT_BOOT_MS) t.inputShown = true
      const resumeChanged = t.resumeObserved === true && (!present || (agentId !== null && t.agentId !== agentId))
      if (present && agentId) t.agentId = agentId
      if (resumeChanged) t.resumeObserved = undefined
      if (present && !processOnly && !t.resumeObserved) t.lifecycleKnown = true
      if (!present) {
        t.presentSince = undefined
        t.inputShown = undefined
        t.sessionReportedAt = undefined
        t.lifecycleKnown = false
        // The process is gone and any in-flight turn died with it. The next
        // launch starts idle and proves itself through fresh hook events.
        t.activeTurnId = null
        t.endedTurnId = null
        t.sessionId = null
        t.turnActive = false
        answered(t)
        idle(t)
        forgetBackground(t)
      }
      recompute(terminalId, undefined, resumeChanged)
      // Kept through the recompute so the finished edge still names the agent.
      if (!present) t.agentId = null
    },

    status: (terminalId) => trackers.get(terminalId)?.status ?? 'notRunning',
    agentId: (terminalId) => trackers.get(terminalId)?.agentId ?? null,
    present: (terminalId) => trackers.get(terminalId)?.present ?? false,

    canReceivePrompt(terminalId) {
      const t = trackers.get(terminalId)
      // One of its agents only checking a permission is no question yet.
      if (!t?.present || t.turnActive || t.compacting || (t.permission && (!t.askedBy || waits(t)))) return false
      if (t.sessionReportedAt !== undefined && now() - t.sessionReportedAt < AGENT_BOOT_MS) return false
      return t.lifecycleKnown || booted(t)
    },

    interruptible(terminalId) {
      const t = trackers.get(terminalId)
      if (!t?.present) return null
      if (waits(t)) return 'question'
      return t.turnActive && !t.compacting && !t.onlyCompacts ? 'turn' : null
    },

    forget(terminalId) {
      trackers.delete(terminalId)
    },
  }
}
