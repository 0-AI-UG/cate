// Threads for the app's home (architecture 12.5): the panels of every
// connected workspace that wait on the person, built as every shell builds
// them (`ThreadWatch`, `mergeThreads`), with the one warning for agents that
// report no status, filtered by the home's search (`matchesSearch`, which also
// picks the workspaces it lists).

import { matchesSearch } from '@kernel/interaction/contract'
import { eachConnection, type WorkspaceConnection } from '@client/connections'
import { documentStoreFor } from '@client/document'
import { machineName, machineOf, type PairedWorkspace } from '@client/workspaces'
import { ThreadWatch, acquireAgentPanels, mergeThreads, type AgentPanelsHandle, type WorkspaceThreads } from '@services/agents/client'
import { subscribeTerminalStatuses, terminalStatuses } from '@services/terminal/client'
import type { MobileSearch, MobileThread, MobileUnreportedAgents, MobileWorkspace } from '../contract'
import type { MobileClient } from './boot'

export interface MobileThreads {
  /** The threads of the connected `workspaces` that match the search, the
   *  warning for agents that report no status, and the workspaces the search
   *  matches. */
  snapshot(entries: readonly PairedWorkspace[], workspaces: readonly MobileWorkspace[], closed: readonly Pick<MobileWorkspace, 'id' | 'name'>[]): { threads: MobileThread[]; unreportedAgents: MobileUnreportedAgents | null; search: MobileSearch }
  setQuery(query: string): void
  subscribe(listener: () => void): () => void
}

interface Live {
  connection: WorkspaceConnection
  watch: ThreadWatch
  agents: AgentPanelsHandle
}

export function createMobileThreads(client: MobileClient): MobileThreads {
  const live = new Map<string, Live>()
  const listeners = new Set<() => void>()
  let query = ''

  const changed = () => {
    for (const listener of [...listeners]) listener()
  }

  eachConnection(client.connections, (connection) => {
    const { workspaceId } = connection
    const agents = acquireAgentPanels(workspaceId)
    const entry: Live = { connection, watch: new ThreadWatch(), agents }
    live.set(workspaceId, entry)
    const offs = [agents.subscribe(changed), () => agents.release(), subscribeTerminalStatuses(workspaceId, changed)]
    return () => {
      for (const off of offs) off()
      if (live.get(workspaceId) === entry) live.delete(workspaceId)
      changed()
    }
  })

  const read = (entry: PairedWorkspace): WorkspaceThreads[] => {
    const workspace = live.get(entry.id)
    if (!workspace) return []
    const store = documentStoreFor(entry.id)
    if (workspace.connection.getState().kind !== 'connected' || !store?.isSynced()) {
      workspace.watch.reset()
      return []
    }
    return [workspace.watch.read({
      workspaceId: entry.id,
      workspaceName: entry.name,
      machineName: machineName(machineOf(entry)),
      panels: store.getSnapshot().panels,
      agents: workspace.agents.getSnapshot(),
      terminals: terminalStatuses(entry.id),
    })]
  }

  return {
    snapshot(entries, workspaces, closed) {
      const byId = new Map(workspaces.map((w) => [w.id, w]))
      const { threads, unreported } = mergeThreads(entries.flatMap(read))
      const search = query.trim()
      const shown = threads.filter((thread) => matchesSearch(search, thread.title, thread.workspaceName)).map((thread): MobileThread => {
        const workspace = byId.get(thread.workspaceId)
        const panel = workspace?.panels?.find((p) => p.id === thread.panel.id)
        const agent = workspace?.agents.find((a) => a.panelId === thread.panel.id)
        return {
          key: thread.key,
          workspaceId: thread.workspaceId,
          workspaceName: thread.workspaceName,
          machineName: thread.machineName,
          panelId: thread.panel.id,
          panelType: thread.panel.type,
          title: thread.title,
          agentId: thread.agentId,
          agentName: thread.agentName,
          worktree: workspace?.worktrees.find((w) => w.id === panel?.worktreeId)?.label ?? null,
          attention: agent?.attention ?? null,
          since: agent?.since ?? null,
          changedLines: agent?.changedLines ?? null,
        }
      })
      return {
        threads: shown,
        unreportedAgents: unreported,
        search: { query: search, workspaceIds: [...workspaces, ...closed].filter((w) => matchesSearch(search, w.name)).map((w) => w.id) },
      }
    },
    setQuery(next) {
      if (next === query) return
      query = next
      changed()
    },
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
  }
}
