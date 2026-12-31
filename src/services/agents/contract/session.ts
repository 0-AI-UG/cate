// Agent sessions and status.

import { AGENT_DEFS, matchAgentDef, type AgentDef, type AgentId } from './registry'
import type { NotificationEvent } from '@workspace/notifications/contract'
import type { ChangedLines } from './changes'

/** Status of the agent a panel hosts, driven only by hook events and pid
 *  presence. */
export type AgentStatus = 'notRunning' | 'running' | 'waitingForInput' | 'finished'

/** One conversation: an agent CLI in a PTY, identified by that CLI's own
 *  session id. */
export interface AgentSession {
  agentId: AgentId | null
  sessionId: string
  /** Absolute path of the checkout the session runs in. */
  cwd: string
  worktreeId?: string
}

/** What a panel's agent does beyond its status. Only what every CLI reports is
 *  a kind here, so a chat reads the same whichever runs in it. None while an
 *  agent runs: it thinks. None while it waits: for a prompt. `asking`: it, or
 *  an agent it started, waits for the person's answer.
 *  `tool`: the call it has running. `failed`, `interrupted`: how its last turn
 *  or compaction ended. */
export type AgentActivity =
  | { kind: 'tool'; tool: string; subject?: string }
  | { kind: 'compacting' }
  | { kind: 'asking'; message: string }
  | { kind: 'failed'; message: string }
  | { kind: 'interrupted' }

/** Work that runs beside the agent's turn, and on after it: a command it left
 *  in the background, or an agent it started. */
export interface AgentBackgroundWork {
  id: string
  kind: 'command' | 'agent'
  /** The command or the agent's task, in a few words. */
  title: string
  /** ISO timestamp. */
  startedAt: string
}

/** What one terminal panel hosts: its agent and status. A panel hosting an
 *  agent has one even before a session exists (a CLI before its first hook). */
export interface PanelAgentState {
  panelId: string
  agentId: AgentId | null
  /** Display name of the agent, or null while none is known. */
  agentName: string | null
  /** What sidebar rows and tabs show for the agent, or null while none
   *  runs (a terminal whose CLI exited). */
  label: string | null
  status: AgentStatus
  activity?: AgentActivity
  /** The commands it left running, and once it is at its prompt the agents it
   *  started that still work, oldest first; absent when there are none. */
  background?: AgentBackgroundWork[]
  /** An agent is observable in the panel right now. */
  present: boolean
  /** At its normal prompt: not busy, not parked on an approval or question. */
  canReceivePrompt: boolean
  session: AgentSession | null
  /** When relation context last went with one of its prompts (epoch ms). */
  contextSentAt?: number
  /** Current relation context will go with the next supported submit. */
  contextPending?: boolean
  /** The agent runs without Cate's hooks: none came from it and its terminal
   *  does not bring it to them, so its status does not reach Cate, nor
   *  connected panel context it. */
  hooksMissing?: true
  /** No hook came from it and its CLI does not say whether it runs Cate's
   *  hooks: it may be showing a question of its own. */
  hooksUnconfirmed?: true
  /** Lines the agent changed from this panel, as the agent changes review
   *  counts them (`changedLinesByPanel`); absent while there are none. */
  changedLines?: ChangedLines
}

/** What a panel's agent means for the user, from the runtime's status only.
 *  `attention`: it waits at its prompt, its turn over or none started yet (an
 *  agent just opened, before its first hook, is ready like any other), and
 *  nothing it started still runs;
 *  `running`: at work, also from launch for an agent Cate launched with a
 *  prompt, and at its prompt while a command or an agent it started runs on (it
 *  takes prompts meanwhile); `blocked`: it asks a question or a permission; `unknown`: present
 *  but its hooks cannot report (`agentHooksIssue`); `finished`: it exited.
 *  Null while no agent was observed. Every client view of agent activity
 *  (titles, threads, the phone) reads this. */
export type AgentPhase = 'running' | 'attention' | 'blocked' | 'unknown' | 'finished'

export function agentPhase(state: PanelAgentState | undefined): AgentPhase | null {
  if (!state) return null
  if (state.present && agentHooksIssue(state)) return 'unknown'
  if (state.status === 'running') return 'running'
  if (state.status === 'waitingForInput') {
    if (!state.canReceivePrompt) return 'blocked'
    return state.background?.length ? 'running' : 'attention'
  }
  if (state.status === 'finished') return 'finished'
  return state.present ? 'attention' : null
}

/** Why a present agent's status does not reach Cate: its hooks are off,
 *  or nothing came from it. Null when none. */
export type AgentHooksIssue = 'off' | 'unconfirmed'

export function agentHooksIssue(state: PanelAgentState | undefined): AgentHooksIssue | null {
  return state?.hooksMissing ? 'off' : state?.hooksUnconfirmed ? 'unconfirmed' : null
}

/** A hooks issue in a few words, as every client labels it. */
export const AGENT_HOOKS_LABELS: Record<AgentHooksIssue, string> = {
  off: 'Cate integration off',
  unconfirmed: 'Cate integration not confirmed',
}

/** What a hooks issue means for the agent named `agentName`, in a sentence. */
export function agentHooksIssueText(issue: AgentHooksIssue, agentName: string): string {
  switch (issue) {
    case 'off': return `${agentName} runs without Cate integration, so its status and connected panels do not reach Cate.`
    case 'unconfirmed': return `${agentName} has not confirmed Cate integration yet. It may be asking something in its terminal, or need an update.`
  }
}

/** `typed`: the prompt was typed but no turn started, so it may still be in
 *  the terminal's input. */
export type AgentSendResult = { ok: true } | { ok: false; error: string; typed?: true }

/** A terminal's resume stamp: the agent session typed back as a resume
 *  command when the terminal is restored. Session state of the terminal
 *  panel; the agents service decides when it changes. */
export interface TerminalResumeStamp {
  agentId: AgentId
  sessionId: string
  cwd: string
}


/** The one "agent needs you" notification. `permission` carries what is
 *  blocked, or what is asked when `question` says it is a question; without it
 *  the agent has replied, and `running` is what it started that still does. */
export function agentAttentionNotification(options: {
  panelId: string
  agentName: string | null
  permission?: string
  /** `askId`: a typed reply answers it. */
  question?: { askId?: string }
  running?: readonly AgentBackgroundWork[]
}): NotificationEvent {
  const name = options.agentName ?? 'Agent'
  if (options.permission && options.question) {
    const { askId } = options.question
    return { kind: 'agent.question', panelId: options.panelId, title: `${name} has a question`, body: options.permission, ...(askId ? { askId } : {}) }
  }
  if (options.permission) return { kind: 'agent.needsPermission', panelId: options.panelId, title: `${name} needs permission`, body: options.permission }
  return options.running?.length
    ? { kind: 'agent.needsInput', panelId: options.panelId, title: `${name} has replied`, body: stillRunning(options.running) }
    : { kind: 'agent.needsInput', panelId: options.panelId, title: `${name} needs input`, body: `${name} is waiting for your response.` }
}

function stillRunning(running: readonly AgentBackgroundWork[]): string {
  const counts = (['command', 'agent'] as const).flatMap((kind) => {
    const count = running.filter((work) => work.kind === kind).length
    return count ? [`${count} ${kind}${count === 1 ? '' : 's'}`] : []
  })
  return `${counts.join(' and ')} ${running.length === 1 ? 'is' : 'are'} still running.`
}

/** Foreground process of a terminal, as its activity scan reports it. */
export type TerminalActivity = { type: 'idle' } | { type: 'running'; processName: string }

/** The agent CLI open in a terminal. An agent is open from launch, before its
 *  first prompt: either it reported (all but opencode do at launch), or
 *  the foreground program is its command. */
export function openTerminalAgent(
  activity: TerminalActivity,
  hookAgentId: AgentId | null,
  hookPresent: boolean,
): AgentDef | null {
  if (hookPresent) return hookAgentId ? AGENT_DEFS[hookAgentId] : null
  return activity.type === 'running' && activity.processName ? matchAgentDef(activity.processName) : null
}

/** Terminal launch intents the agents service resolves. */
export const AGENT_LAUNCH = {
  /** A started agent: `{ agentId }`, its interactive session in place of the
   *  shell. */
  start: 'agents.start',
} as const
