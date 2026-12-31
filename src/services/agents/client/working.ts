// When a panel's agent goes back to work, what it asked for is answered: a
// shell withdraws the notification it showed for it. What only still runs
// beside a turn that is over answers nothing: its reply stays.

import { agentPhase } from '../contract'
import { acquireAgentPanels } from './panelStates'

export interface AgentConnections {
  getSnapshot(): readonly { readonly workspaceId: string }[]
  subscribe(listener: () => void): () => void
}

/** Calls `working` for every agent panel of every open workspace that is back
 *  at work, whenever the agent states change: its turn runs, or what it asked,
 *  also beside a turn that is over, was answered. */
export function onAgentsWorking(connections: AgentConnections, working: (workspaceId: string, panelId: string) => void): () => void {
  const attached = new Map<string, () => void>()
  const attachOne = (workspaceId: string) => {
    const panels = acquireAgentPanels(workspaceId)
    /** Panels that asked something when last seen. */
    const asked = new Set<string>()
    const off = panels.subscribe(() => {
      for (const [panelId, state] of Object.entries(panels.getSnapshot())) {
        const phase = agentPhase(state)
        if (phase === 'running' && (state.status === 'running' || asked.has(panelId))) working(workspaceId, panelId)
        if (phase === 'blocked') asked.add(panelId)
        else asked.delete(panelId)
      }
    })
    return () => {
      off()
      panels.release()
    }
  }
  const sync = () => {
    const current = new Set(connections.getSnapshot().map((connection) => connection.workspaceId))
    for (const [workspaceId, detach] of attached) {
      if (current.has(workspaceId)) continue
      attached.delete(workspaceId)
      detach()
    }
    for (const workspaceId of current) {
      if (!attached.has(workspaceId)) attached.set(workspaceId, attachOne(workspaceId))
    }
  }
  const stop = connections.subscribe(sync)
  sync()
  return () => {
    stop()
    for (const detach of attached.values()) detach()
    attached.clear()
  }
}
