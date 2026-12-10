// The sidebar section of each listed workspace (`workspacePlacement`), kept
// current as connections come and go, change state, or run out of grace.

import { useEffect, useState } from 'react'
import { placementChangesAt, workspacePlacement, type WorkspaceEntry, type WorkspacePlacement } from '@client/workspaces'
import { tryClientApp } from '../app'

export function useWorkspacePlacements(entries: readonly WorkspaceEntry[]): ReadonlyMap<string, WorkspacePlacement> {
  const connections = tryClientApp()?.connections
  const [, setTick] = useState(0)

  useEffect(() => {
    if (!connections) return
    const bump = () => setTick((t) => t + 1)
    let offs: (() => void)[] = []
    const wire = () => {
      for (const off of offs) off()
      offs = connections.getSnapshot().map((connection) => connection.subscribe(bump))
      bump()
    }
    const offRegistry = connections.subscribe(wire)
    wire()
    return () => {
      offRegistry()
      for (const off of offs) off()
    }
  }, [connections])

  const now = Date.now()
  const stateOf = (id: string) => connections?.get(id)?.state ?? null
  const placements = new Map(entries.map((entry) => [entry.id, workspacePlacement(stateOf(entry.id), now)]))
  const next = Math.min(...entries.map((entry) => placementChangesAt(stateOf(entry.id), now) ?? Infinity))

  // A dropped connection moves once its grace runs out.
  useEffect(() => {
    if (!Number.isFinite(next)) return
    const timer = setTimeout(() => setTick((t) => t + 1), Math.max(0, next - Date.now()) + 50)
    return () => clearTimeout(timer)
  }, [next])

  return placements
}
