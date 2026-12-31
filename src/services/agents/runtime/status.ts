// The terminal agents' status state machine, driven only by hook events and
// pid presence. There is no screen scraping.
//
// Hook events move a terminal between running and waiting: turn-start runs,
// turn-end waits and asks for attention, session-end waits silently (the
// process may keep running after /clear), permission-wait (the CLI asks the
// person) waits and asks for permission until the CLI says it is answered,
// turn-resume runs again silently. Several calls may ask at once: the one on
// the screen is what the agent asks, and it asks until the last is answered.
// The events are authoritative, so no settle timer.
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

import type { ProgramStatus } from '@services/terminal/runtime'
import { randomUUID } from 'node:crypto'
import { AGENT_HOOK_SPECS, toolRequest, type AgentActivity, type AgentAsk, type AgentAskContent, type AgentHookEvent, type AgentId, type AgentStatus, toolName, takesReply } from '../contract'

export interface StatusSignals {
  /** The agent is present in the terminal. */
  present: boolean
  /** It was present on the previous observation (the finished edge). */
  wasPresent: boolean
  /** A turn is in flight (turn-start seen more recently than a turn-end). */
  active: boolean
  /** The person is asked something. */
  asked?: boolean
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
  if (s.asked) return 'waitingForInput'
  if (s.active || s.compacting) return 'running'
  return 'waitingForInput'
}

export interface AgentStatusChange {
  terminalId: string
  status: AgentStatus
  previous: AgentStatus
  agentId: AgentId | null
  /** Set when the change should reach the user: a turn ended or the agent, or
   *  one it started, asks the person something (then `permission` says what). The latter also when it already waited at its prompt, or works on:
   *  `status` is then `previous`. */
  attention?: { permission?: string }
}

interface OpenAsk {
  /** The CLI's own id of it, when it has one. */
  id: string
  /** The tool call that asks, when it started already. */
  call?: string
  text?: string
  /** What a client can answer. */
  content?: AgentAskContent
  question?: true
  /** The agent this one started that asks. */
  by?: string
}

interface Tracker {
  present: boolean
  wasPresent: boolean
  /** A hook proved lifecycle state for this launch. */
  lifecycleKnown: boolean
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
  /** The agent this one started that asks, when it is not the turn. */
  askedBy: string | null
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
  /** What is asked and not answered, the one on the screen first. */
  asks: OpenAsk[]
  /** What it would go on with, at its prompt; until something else starts. */
  offer: OpenAsk | null
  /** What it asks while it works on, oldest first; until another turn starts. */
  standing: OpenAsk[]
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
  /** The agents it started that run on beside its turn, as the CLI says. */
  agents(terminalId: string): Array<{ id: string; name: string; input: unknown; startedAt: string }>
  /** The agent's calls that run, each with whether it does so in the
   *  background. */
  runningCalls(terminalId: string): Map<string, boolean>
  /** Whether an agent this one started is known to have ended; `startedAt`:
   *  when (epoch ms). Its session store says the rest. */
  subagentEnded(terminalId: string, id: string, startedAt: number): boolean
  /** Presence from an activity scan. `processOnly`: seen only as the
   *  foreground process, no hook-registered pid. `bootsSilently`: its hooks are
   *  installed and trusted, so a prompt it takes will be reported.
   *  `readsInput`: its TUI shows the cursor and takes pastes. */
  notePresence(terminalId: string, present: boolean, processOnly: boolean, agentId: AgentId | null, bootsSilently?: boolean, readsInput?: boolean): void
  status(terminalId: string): AgentStatus
  agentId(terminalId: string): AgentId | null
  present(terminalId: string): boolean
  /** What the agent asks now that a client can answer for the person; null
   *  when nothing is asked or only the terminal can. */
  ask(terminalId: string): AgentAsk | null
  /** The id of what waits for an answer now, whoever can give it. */
  openAsk(terminalId: string): string | null
  /** What it offers to go on with, at its prompt. */
  offer(terminalId: string): string | null
  /** What it asks without waiting for the answer. */
  standing(terminalId: string): string | null
  /** Whether what is told as `body` is a question, with its id when a typed
   *  reply answers it; null for anything else. */
  question(terminalId: string, body: string): { askId?: string } | null
  /** At its normal prompt: proven by a hook, or booted with no hook yet.
   *  Excludes a mid-turn permission prompt even though both show as waiting. */
  canReceivePrompt(terminalId: string): boolean
  /** What must have happened when the CLI declares `state` and the hooks left
   *  it otherwise; null when they agree. That it works says nothing about a
   *  turn: Claude Code says so too while only a command it left runs on. */
  contradicts(terminalId: string, state: ProgramStatus['state']): Pick<AgentHookEvent, 'kind' | 'interrupted' | 'error'> | null
  /** It would take what is typed as a prompt, at once or after its turn: it is
   *  up, and no question is open that the Enter would answer. */
  takesTyping(terminalId: string): boolean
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

const answered = (t: Tracker): void => {
  t.askedBy = null
  t.asks = []
}

const offerOf = (t: Tracker): OpenAsk | null => t.turnActive || t.compacting ? null : t.offer

/** What a person can answer now, what the agent waits for first. */
const openOf = (t: Tracker): OpenAsk | undefined => t.asks[0] ?? offerOf(t) ?? t.standing[0]

/** Which one is on the screen is not known when different agents ask. */
const unclear = (t: Tracker): boolean => t.asks.some(({ by }) => by !== t.asks[0].by)

const askedText = (t: Tracker): string => permissionBody(unclear(t) ? `${t.asks.length} requests wait for your approval.` : t.asks[0]?.text)

/** What is asked from now on, the one on the screen first. */
function nowAsks(t: Tracker, asks: OpenAsk[]): void {
  t.asks = asks
  t.askedBy = asks[0]?.by ?? null
}

/** Those `over` says are answered go; the next one is asked. */
const settleAsks = (t: Tracker, over: (ask: OpenAsk) => boolean): void => nowAsks(t, t.asks.filter((ask) => !over(ask)))

/** What an event that the turn runs on says about `ask`. */
function settles(event: AgentHookEvent, ask: OpenAsk): boolean {
  if (event.askId !== undefined) return ask.id === event.askId
  const { tool } = event
  if (!tool) return true
  // Another call may start or end beside the one that asks.
  if (ask.call) return ask.call === tool.id || (!tool.done && !AGENT_HOOK_SPECS[event.agentId].asksAtOnce)
  return !tool.done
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
  t.offer = null
  t.standing = []
}

function activityOf(t: Tracker): AgentStatusActivity | null {
  // The question is what the person sees, not what runs under it.
  if (t.asks.length) return { kind: 'asking', message: askedText(t) }
  if (t.compacting || t.onlyCompacts) return { kind: 'compacting' }
  if (t.turnActive) {
    const tool = [...t.tools.values()].at(-1)
    return tool ? { kind: 'tool', ...tool } : null
  }
  if (t.offer) return { kind: 'asking', message: permissionBody(t.offer.text) }
  if (t.error !== null) return { kind: 'failed', message: t.error }
  if (t.interrupted) return { kind: 'interrupted' }
  return t.standing.length ? { kind: 'asking', message: permissionBody(t.standing[0].text) } : null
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
        askedBy: null,
        asks: [],
        offer: null,
        standing: [],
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

  /** Publishes the status. A repeated permission wait still cannot ask twice. */
  const recompute = (terminalId: string, attention?: AgentStatusChange['attention']): void => {
    const t = trackers.get(terminalId)
    if (!t) return
    const asks = t.asks.length > 0
    const asksNow = asks && !t.asking && attention?.permission !== undefined
    t.asking = asks
    const status = resolveAgentStatus({
      present: t.present,
      wasPresent: t.wasPresent,
      active: t.turnActive,
      asked: asks,
      compacting: t.compacting,
      processOnly: !t.lifecycleKnown,
      booted: booted(t),
    })
    if (t.status === status && !asksNow) return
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

  /** Something is asked, `by` an agent this one started. Beside what the same
   *  agent asks already only when the CLI asks several at once: any other asks
   *  again, or the last answer was not seen. */
  const asks = (t: Tracker, event: AgentHookEvent, by?: string): void => {
    const beside = t.asks.filter((ask) => ask.by !== by || AGENT_HOOK_SPECS[event.agentId].asksAtOnce)
    const call = event.askCall ?? (event.permission === undefined ? undefined
      : [...t.tools].findLast(([id, { name, input }]) => toolRequest(name, input) === event.permission && !beside.some((ask) => ask.call === id))?.[0])
    const ask: OpenAsk = {
      id: event.askId ?? randomUUID(), ...(call ? { call } : {}),
      text: event.permission, ...(event.ask ? { content: event.ask } : {}),
      ...(event.question ? { question: true } : {}),
      ...(by ? { by } : {}),
    }
    if (!beside.some(({ id }) => id === ask.id)) nowAsks(t, [...beside, ask])
  }

  /** What an agent this one started says: it works on, asks, or ended. */
  const noteSubagent = (t: Tracker, event: AgentHookEvent, { id, started, runsOn, done }: NonNullable<AgentHookEvent['subagent']>): void => {
    if (done) {
      t.endedAgents.add(id)
      t.workingAgents?.delete(id)
      t.background.delete(id)
    } else if (started) {
      t.endedAgents.delete(id)
      t.workingAgents?.add(id)
      if (runsOn) t.background.set(id, { name: 'Agent', input: undefined, startedAt: startOf(now()), agent: true })
    }
    if (event.kind === 'permission-wait') {
      asks(t, event, id)
      recompute(event.terminalId, { permission: askedText(t) })
    } else if (t.asks.some(({ by }) => by === id)) {
      // It goes on, or ended: its question was answered.
      settleAsks(t, (ask) => ask.by === id && (done === true || settles(event, ask)))
      recompute(event.terminalId)
    }
  }

  /** The commands, or the agents, that run on. */
  const left = (terminalId: string, agents: boolean) => [...trackers.get(terminalId)?.background ?? []]
    .flatMap(([id, { agent, name, input, startedAt }]) => !!agent === agents ? [{ id, name, input, startedAt }] : [])

  /** A command that seemed to run on after its turn ended with it: its end came
   *  late. */
  const noteLate = (t: Tracker, { terminalId, tool }: AgentHookEvent): void => {
    const over = tool?.done && !tool.background ? [...t.background].filter(([, { callId }]) => callId === tool.id) : []
    for (const [task] of over) t.background.delete(task)
    if (over.length) recompute(terminalId)
  }

  const note = (t: Tracker, event: AgentHookEvent): void => {
    // Metadata and delayed child or previous-session hooks cannot end or
    // block the current turn. Session and turn starts are the identity
    // boundaries.
    if (event.kind !== 'session-start' && event.kind !== 'turn-start' && event.kind !== 'session-title') {
      if (t.agentId && t.agentId !== event.agentId) return
      if (t.sessionId && event.sessionId && t.sessionId !== event.sessionId) return
      if (t.activeTurnId && event.turnId && t.activeTurnId !== event.turnId) return noteLate(t, event)
      if (event.turnId && event.turnId === t.endedTurnId) {
        const goesOn = event.kind === 'turn-resume' && event.tool && !event.tool.done && !t.interrupted
        // The CLI confirms the question of an agent that works on.
        const confirms = event.kind === 'permission-wait' && t.askedBy !== null
        if (!goesOn && !confirms) return noteLate(t, event)
        if (goesOn) t.endedTurnId = null
      }
    }
    if (event.subagent) {
      if (t.agentId === event.agentId) noteSubagent(t, event, event.subagent)
      return
    }
    const sameAgent = t.agentId === event.agentId
    t.agentId = event.agentId
    t.lifecycleKnown = true
    if (event.kind === 'session-title') return
    const update = (attention?: AgentStatusChange['attention']) => recompute(event.terminalId, attention)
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
      // It works on after what looked like the end.
      if (!event.tool.done && t.turnActive) t.interrupted = false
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
        if (event.ask && event.askId && !t.standing.some(({ id }) => id === event.askId)) {
          t.standing.push({ id: event.askId, text: event.permission, content: event.ask, ...(event.question ? { question: true } : {}) })
          onChange({ terminalId: event.terminalId, status: t.status, previous: t.status, agentId: t.agentId, attention: { permission: permissionBody(event.permission) } })
        }
        break
      case 'turn-start': {
        const again = sameAgent && t.turnActive && AGENT_HOOK_SPECS[event.agentId].repeatsTurnStart === true
        t.sessionId = event.sessionId
        t.activeTurnId = event.turnId ?? null
        t.endedTurnId = null
        t.turnActive = true
        if (!again) settleAsks(t, ({ by }) => !by)
        update()
        break
      }
      case 'turn-resume':
        t.turnActive = true
        t.activeTurnId ??= event.turnId ?? null
        settleAsks(t, (ask) => !ask.by && settles(event, ask))
        t.standing = t.standing.filter(({ id }) => id !== event.askId)
        update()
        break
      case 'turn-end': {
        // Also lands after a denied permission: the status already waits
        // then, so the transition gate swallows a second notification.
        t.endedTurnId = event.turnId ?? t.activeTurnId
        t.activeTurnId = null
        t.turnActive = false
        if (AGENT_HOOK_SPECS[event.agentId].commandsRunOn) {
          for (const [callId, { name, input }] of t.tools) {
            // One still asked for never ran.
            if (toolName(name) === 'Bash' && !t.asks.some(({ call }) => call === callId)) t.background.set(callId, { callId, name, input, startedAt: startOf(now()) })
          }
        }
        if (event.background) {
          const still = new Map(event.background.map((work) => [work.id, work]))
          for (const task of t.background.keys()) if (!still.has(task)) t.background.delete(task)
          for (const { id, agent, input } of still.values()) {
            if (!t.background.has(id)) t.background.set(id, { name: agent ? 'Agent' : 'Bash', input, startedAt: startOf(now()), ...(agent ? { agent } : {}) })
          }
          t.workingAgents = new Set(event.background.flatMap(({ id, agent }) => agent ? [id] : []))
        }
        settleAsks(t, ({ by }) => !by || (!!event.background && !t.workingAgents?.has(by)))
        t.tools.clear()
        t.compacting = false
        // An interrupted turn is silent: the user is already at the terminal.
        // So is a compaction: no work of the agent's finished.
        const silent = event.silent || t.interrupted || t.onlyCompacts
        t.onlyCompacts = false
        t.offer = event.ask ? { id: event.askId ?? randomUUID(), text: event.permission, content: event.ask } : null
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
      case 'permission-wait': {
        if (!t.askedBy) {
          t.turnActive = true
          t.activeTurnId ??= event.turnId ?? null
        }
        asks(t, event)
        update({ permission: askedText(t) })
        break
      }
    }
  }

  const ask = (terminalId: string): AgentAsk | null => {
    const t = trackers.get(terminalId)
    const open = t && !t.askedBy && !unclear(t) ? openOf(t) : undefined
    return open?.content ? { id: open.id, ...open.content } : null
  }

  return {
    noteHookEvent(event) {
      const t = trackerFor(event.terminalId)
      const does = () => JSON.stringify([activityOf(t), t.asks[0]?.id, t.asks.length, t.standing.map(({ id }) => id), [...t.background], [...t.endedAgents]])
      const before = does()
      note(t, event)
      return does() !== before
    },

    activity: (terminalId) => {
      const t = trackers.get(terminalId)
      return t ? activityOf(t) : null
    },
    background: (terminalId) => left(terminalId, false),
    agents: (terminalId) => left(terminalId, true),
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
      if (present && agentId) t.agentId = agentId
      // One that reports nothing until its first prompt may still be opening:
      // its process alone says no more.
      if (present && !processOnly && (!t.agentId || AGENT_HOOK_SPECS[t.agentId].reportsAtLaunch)) t.lifecycleKnown = true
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
      recompute(terminalId)
      // Kept through the recompute so the finished edge still names the agent.
      if (!present) t.agentId = null
    },

    status: (terminalId) => trackers.get(terminalId)?.status ?? 'notRunning',
    agentId: (terminalId) => trackers.get(terminalId)?.agentId ?? null,
    present: (terminalId) => trackers.get(terminalId)?.present ?? false,

    ask,
    question(terminalId, body) {
      const t = trackers.get(terminalId)
      const told = t && [...t.asks, offerOf(t), ...t.standing].find((one) => one && permissionBody(one.text) === body)
      if (!told?.question) return null
      // Answered by its id only while it is the one a client can answer.
      const open = ask(terminalId)
      return open?.id === told.id && takesReply(open) ? { askId: open.id } : {}
    },
    openAsk(terminalId) {
      const t = trackers.get(terminalId)
      return t ? openOf(t)?.id ?? null : null
    },
    offer(terminalId) {
      const t = trackers.get(terminalId)
      const offer = t && offerOf(t)
      return offer ? permissionBody(offer.text) : null
    },
    standing(terminalId) {
      const standing = trackers.get(terminalId)?.standing.at(-1)
      return standing ? permissionBody(standing.text) : null
    },
    canReceivePrompt(terminalId) {
      const t = trackers.get(terminalId)
      if (!t?.present || t.turnActive || t.compacting || t.asks.length) return false
      if (t.sessionReportedAt !== undefined && now() - t.sessionReportedAt < AGENT_BOOT_MS) return false
      return t.lifecycleKnown || booted(t)
    },

    contradicts(terminalId, state) {
      const t = trackers.get(terminalId)
      if (!t?.present) return null
      const own = t.asks.some(({ by }) => !by)
      if (state === 'blocked') return t.asks.length ? null : { kind: 'permission-wait' }
      if (state === 'working') return own && !t.askedBy ? { kind: 'turn-resume' } : null
      if (!t.turnActive && !t.compacting && !own) return null
      return { kind: 'turn-end', ...(state === 'idle' ? { interrupted: true } : state === 'error' ? { error: 'The request failed.' } : {}) }
    },

    takesTyping(terminalId) {
      const t = trackers.get(terminalId)
      return !!t?.present && t.lifecycleKnown && !t.asks.length
    },

    interruptible(terminalId) {
      const t = trackers.get(terminalId)
      if (!t?.present) return null
      if (t.asks.length) return 'question'
      return t.turnActive && !t.compacting && !t.onlyCompacts ? 'turn' : null
    },

    forget(terminalId) {
      trackers.delete(terminalId)
    },
  }
}
