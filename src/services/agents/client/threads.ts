// Threads (architecture 12.5): the panels that wait on the person, as every
// shell lists them: an agent whose turn is over or that asks something, or a
// command that finished. Working panels are no threads (their titles
// shimmer). Agents whose status does not reach Cate (hooks off or not yet
// approved) are no threads either: every shell shows one warning for all of
// them (`unreported`).

import type { TerminalStatus, TerminalStatuses } from '@services/terminal/contract'
import type { PanelRecord } from '@workspace/document/contract'
import { agentHooksIssue, agentPhase, type AgentId, type AgentPanelStates, type PanelAgentState } from '../contract'
import { agentPanelTitle } from './panelStates'

/** The panel waits on the person: its agent's turn is over or it asks
 *  something, or (no agent) the command it ran finished. */
export function waitsOnPerson(agent: PanelAgentState | undefined, terminal: TerminalStatus | undefined, ran: boolean): boolean {
  const phase = agentPhase(agent)
  if (phase) return phase === 'attention' || phase === 'blocked'
  return ran && !!terminal?.alive && terminal.activity.type !== 'running'
}

/** A thread as every shell lists it. */
export interface Thread {
  /** Unique across workspaces (`threadKey`). */
  key: string
  workspaceId: string
  workspaceName: string
  panel: PanelRecord
  /** The panel's title, else its agent's session title (`agentPanelTitle`). */
  title: string
  agentId: AgentId | null
  agentName: string | null
  /** Where the workspace runs, in words (`machineName` in client/workspaces). */
  machineName: string
}

/** What one connected workspace's threads are made of. */
export interface WorkspaceThreadsInput {
  workspaceId: string
  workspaceName: string
  machineName: string
  panels: Readonly<Record<string, PanelRecord>>
  agents: AgentPanelStates
  terminals: TerminalStatuses
}

/** One workspace's threads, in panel order, and how many of its agents
 *  report no status. */
export interface WorkspaceThreads<T extends Thread = Thread> {
  workspaceId: string
  threads: T[]
  unreported: number
}

/** Agents that report no status, across workspaces: one warning. */
export interface UnreportedAgents {
  count: number
  /** The first workspace with one: where its agent settings open. */
  workspaceId: string
}

/** Every workspace's threads in one list, and the one warning. */
export interface Threads<T extends Thread = Thread> {
  threads: T[]
  unreported: UnreportedAgents | null
}

export function threadKey(workspaceId: string, panelId: string): string {
  return JSON.stringify([workspaceId, panelId])
}

/** One workspace's threads as this client watches them: remembers which
 *  panels ran a command, so a finished command waits on the person. */
export class ThreadWatch {
  private readonly ran = new Set<string>()

  read(input: WorkspaceThreadsInput): WorkspaceThreads {
    const byPanel = new Map(Object.values(input.terminals).map((t) => [t.panelId, t]))
    let unreported = 0
    const threads = Object.values(input.panels).flatMap((panel): Thread[] => {
      const agent = input.agents[panel.id]
      const terminal = byPanel.get(panel.id)
      if (agent?.present && agentHooksIssue(agent)) unreported++
      if (terminal?.activity.type === 'running') this.ran.add(panel.id)
      if (!waitsOnPerson(agent, terminal, this.ran.has(panel.id))) return []
      return [{
        key: threadKey(input.workspaceId, panel.id),
        workspaceId: input.workspaceId,
        workspaceName: input.workspaceName,
        panel,
        title: agentPanelTitle(panel.title, agent),
        agentId: agent?.agentId ?? null,
        agentName: agent?.agentName ?? null,
        machineName: input.machineName,
      }]
    })
    return { workspaceId: input.workspaceId, threads, unreported }
  }

  /** The connection went: what ran before is not this client's to show. */
  reset(): void {
    this.ran.clear()
  }
}

export function mergeThreads<T extends Thread>(parts: readonly WorkspaceThreads<T>[]): Threads<T> {
  const first = parts.find((part) => part.unreported > 0)
  const count = parts.reduce((sum, part) => sum + part.unreported, 0)
  return { threads: parts.flatMap((part) => part.threads), unreported: first ? { count, workspaceId: first.workspaceId } : null }
}
