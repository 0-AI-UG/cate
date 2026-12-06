// Threads (architecture 12.5): the panels where an agent or a command is at
// work or waits on the person, as every shell lists them. Only agent hooks
// prove a blocking human prompt; shell activity proves only that a command
// stopped. Exited and never-used terminals are not threads.

import type { TerminalStatus } from '@services/terminal/contract'
import { agentHooksIssue, agentPhase, type AgentConversation, type AgentHooksIssue, type PanelAgentState } from '../contract'

export type ThreadPhase = 'blocked' | 'attention' | 'running' | 'unknown'

export interface ThreadActivity {
  phase: ThreadPhase
  label: string
  /** Why an `unknown` thread's status does not reach Cate. */
  hooks?: AgentHooksIssue
}

const HOOKS_LABELS: Record<AgentHooksIssue, string> = { off: 'Hooks off', needsApproval: 'Hooks need approval' }

/** The thread a panel is, from its agent state, its terminal and whether it
 *  ran something since this client watched it; null when it is none. */
export function threadActivity(agent: PanelAgentState | undefined, terminal: TerminalStatus | undefined, ran: boolean): ThreadActivity | null {
  const phase = agentPhase(agent)
  if (phase === 'running') return { phase, label: 'Working' }
  if (phase === 'attention') return { phase, label: 'Ready for your next prompt' }
  if (phase === 'blocked') return { phase, label: 'Needs your response' }
  if (phase === 'finished') return null
  if (phase === 'unknown') {
    const hooks = agentHooksIssue(agent)
    return hooks ? { phase, label: HOOKS_LABELS[hooks], hooks } : { phase, label: 'Status unavailable' }
  }
  if (!terminal || !terminal.alive) return null
  if (terminal.activity.type === 'running') return { phase: 'running', label: terminal.activity.processName || 'Running' }
  return ran ? { phase: 'attention', label: 'Command finished' } : null
}

/** One workspace's threads as this client watches them: remembers which
 *  panels ran something, so a finished command waits on the person. */
export class ThreadWatch {
  private readonly ran = new Set<string>()

  activity(panelId: string, agent: PanelAgentState | undefined, terminal: TerminalStatus | undefined): ThreadActivity | null {
    if (terminal?.activity.type === 'running' || agentPhase(agent) === 'running') this.ran.add(panelId)
    return threadActivity(agent, terminal, this.ran.has(panelId))
  }

  /** The connection went: what ran before is not this client's to show. */
  reset(): void {
    this.ran.clear()
  }
}

/** Threads by section: blocked on the person, ready for them, working, and
 *  those whose status is unknown. */
export function groupThreads<T extends { phase: ThreadPhase }>(threads: readonly T[]): Record<'blocked' | 'attention' | 'working' | 'unknown', T[]> {
  const groups: Record<'blocked' | 'attention' | 'working' | 'unknown', T[]> = { blocked: [], attention: [], working: [], unknown: [] }
  for (const thread of threads) groups[thread.phase === 'running' ? 'working' : thread.phase].push(thread)
  return groups
}

/** What a working agent thread is doing now: its latest tool step of this
 *  turn, else the first line of its latest reply; null when neither (the
 *  prompt itself is never reused as a summary). */
export function threadActivityText(chat: AgentConversation | null): string | null {
  if (!chat) return null
  const lastPrompt = chat.messages.findLastIndex((message) => message.role === 'user')
  const promptAt = Date.parse(chat.messages[lastPrompt]?.createdAt ?? '')
  const step = chat.steps.at(-1)
  const reply = chat.messages.slice(lastPrompt + 1).findLast((message) => message.role === 'assistant')
  const replyAt = Date.parse(reply?.createdAt ?? '')
  if (step && (lastPrompt < 0 || (Number.isFinite(promptAt) && Date.parse(step.at) >= promptAt))
    && (!reply || (Number.isFinite(replyAt) && Date.parse(step.at) >= replyAt))) {
    return step.subject ? `${step.tool}: ${step.subject}` : step.tool
  }
  return reply?.text.trim().split('\n').find((line) => line.trim())?.trim() || null
}
