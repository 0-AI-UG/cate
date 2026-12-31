// The agents of every connected workspace, live, for Threads, panels and
// chats: each panel's agent state (the `agents.panels` channel), what
// it last asked for (the notification events every client consumes; the
// core's gate decides which reach the app as banners).

import { eachConnection, type WorkspaceConnection } from '@client/connections'
import { documentStoreFor } from '@client/document'
import { pushCollapseId } from '@runtime/push/contract'
import { acquireAgentPanels, agentPanelTitle, onAgentsWorking } from '@services/agents/client'
import { attachNotifications, createNotificationGate } from '@workspace/notifications/client'
import { notificationSubject, panelSubject } from '@workspace/notifications/contract'
import { AGENT_HOOKS_LABELS, agentHooksIssue, agentHooksIssueText, agentPhase, type AgentPanelStates, type AgentPhase } from '@services/agents/contract'
import type { MobileAgent, MobileBridge } from '../contract'
import type { MobileClient } from './boot'

export interface MobileAgents {
  /** The state of the workspace's agent panels. */
  agents(workspaceId: string): MobileAgent[]
  subscribe(listener: () => void): () => void
}

/** What this phone saw of a workspace's agents: kept while it is not in the
 *  workspace, which its agents outlive. */
interface Seen {
  /** The panels whose agent wanted the person since it last worked, with
   *  what it asks permission for, if it does. */
  attention: Map<string, string | null>
  since: Map<string, { phase: AgentPhase | null; at: number }>
}

interface Live extends Seen {
  states: AgentPanelStates
}

export function createMobileAgents(client: MobileClient, bridge: MobileBridge): MobileAgents {
  const live = new Map<string, Live>()
  const seen = new Map<string, Seen>()
  const listeners = new Set<() => void>()

  const changed = () => {
    for (const listener of [...listeners]) listener()
  }

  /** As the computer files a push about the same subject. */
  const collapseId = (workspaceId: string, subject: string | undefined): string => {
    const connection = client.connections.get(workspaceId)
    const target = connection?.machine.target
    return pushCollapseId(connection && target?.kind === 'paired' ? `${target.machineId}.${connection.idOnMachine}` : workspaceId, subject, Date.now())
  }

  const attach = (connection: WorkspaceConnection): (() => void) => {
    const { workspaceId } = connection
    const kept = seen.get(workspaceId) ?? { attention: new Map(), since: new Map() }
    seen.set(workspaceId, kept)
    const entry: Live = { states: {}, ...kept }
    live.set(workspaceId, entry)

    const panels = acquireAgentPanels(workspaceId)
    const takeStates = () => {
      entry.states = panels.getSnapshot()
      const now = Date.now()
      for (const [panelId, state] of Object.entries(entry.states)) {
        const phase = agentPhase(state)
        if (entry.since.get(panelId)?.phase !== phase) entry.since.set(panelId, { phase, at: now })
      }
      changed()
    }
    const off = panels.subscribe(takeStates)
    takeStates()

    return () => {
      off()
      panels.release()
      if (live.get(workspaceId) === entry) live.delete(workspaceId)
      changed()
    }
  }

  eachConnection(client.connections, attach)

  // Notification events, consumed as every client consumes them: what a
  // panel asked for shows on its agent until it works again, and the gate
  // (this device's settings) decides which reach the app.
  const gate = createNotificationGate({
    settings: client.settings,
    // The app decides what shows while it is in front: it knows which agent
    // is on screen.
    isFocused: () => false,
    show(workspaceId, event) {
      void bridge('notification.show', {
        id: collapseId(workspaceId, notificationSubject(event).name),
        workspaceId,
        panelId: event.panelId ?? null,
        kind: event.kind,
        title: event.title,
        body: event.body,
        ...(event.kind === 'agent.question' && event.askId ? { askId: event.askId } : {}),
      }).catch(() => {})
    },
  })
  attachNotifications(client.connections, (workspaceId, event) => {
    const entry = live.get(workspaceId)
    const { waitingPanelId } = notificationSubject(event)
    if (entry && waitingPanelId) entry.attention.set(waitingPanelId, event.kind === 'agent.needsPermission' || event.kind === 'agent.question' ? event.body : null)
    changed()
    gate.show(workspaceId, event)
  })
  onAgentsWorking(client.connections, (workspaceId, panelId) => {
    gate.cancel(workspaceId, panelId)
    if (!live.get(workspaceId)?.attention.delete(panelId)) return
    changed()
    void bridge('notification.withdraw', { id: collapseId(workspaceId, panelSubject(panelId).name) }).catch(() => {})
  })

  return {
    agents(workspaceId) {
      const entry = live.get(workspaceId)
      if (!entry) return []
      const doc = documentStoreFor(workspaceId)?.getSnapshot()
      return Object.values(entry.states).flatMap((state): MobileAgent[] => {
        const panel = doc?.panels[state.panelId]
        if (!panel) return []
        const phase = agentPhase(state)
        const hooks = agentHooksIssue(state)
        return [{
          panelId: state.panelId,
          title: agentPanelTitle(panel.title, state) || state.agentName || 'Agent',
          agentName: state.agentName,
          logo: state.label ? state.agentId : null,
          phase,
          present: state.present,
          // Only an agent that asks something says what; one that is just
          // done is in the list for that.
          attention: phase === 'blocked' ? entry.attention.get(state.panelId) ?? `${state.agentName ?? 'The agent'} is waiting for your answer.` : null,
          since: entry.since.get(state.panelId)?.at ?? Date.now(),
          checkout: state.session?.cwd ?? (panel.worktreeId ? doc?.worktrees[panel.worktreeId]?.path ?? null : null),
          changedLines: state.changedLines ?? null,
          hooks: hooks && { issue: hooks, label: AGENT_HOOKS_LABELS[hooks], text: agentHooksIssueText(hooks, state.agentName ?? 'This agent') },
        }]
      })
    },
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
  }
}
