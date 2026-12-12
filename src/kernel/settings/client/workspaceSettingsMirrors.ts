// The settings mirror of every open workspace, for one client: made on first
// use from the workspace's runtime (the runtime slot) and dropped when that
// runtime goes. Each shell keeps one, over the composed workspace table.

import { subscribeRuntimes, tryRuntimeFor } from '@kernel/rpc/client'
import type { RuntimeProxy } from '@kernel/rpc/contract'
import type { SettingsTable } from '../contract'
import { createWorkspaceSettingsMirror, type WorkspaceSettingsMirror } from './workspaceSettingsMirror'

export interface WorkspaceSettingsMirrors<S extends object> {
  /** The mirror of an open workspace, or null when it is not open. */
  of(workspaceId: string): WorkspaceSettingsMirror<S> | null
  /** All of a workspace's settings, the same object until they change; the
   *  defaults while it is not open. */
  values(workspaceId: string): S
  /** Calls `listener` when the settings of `workspaceId` change or its
   *  runtime comes or goes; without one, on every workspace's. */
  subscribe(listener: () => void, workspaceId?: string): () => void
  dispose(): void
}

interface Entry<S extends object> {
  runtime: RuntimeProxy
  mirror: WorkspaceSettingsMirror<S>
  values: S
}

export function createWorkspaceSettingsMirrors<S extends object>(table: SettingsTable<S>): WorkspaceSettingsMirrors<S> {
  const entries = new Map<string, Entry<S>>()
  const listeners = new Map<string, Set<() => void>>()
  const everyListeners = new Set<() => void>()

  const notify = (workspaceId: string): void => {
    for (const listener of [...(listeners.get(workspaceId) ?? [])]) listener()
    for (const listener of [...everyListeners]) listener()
  }

  const drop = (workspaceId: string): void => {
    const entry = entries.get(workspaceId)
    if (!entry) return
    entries.delete(workspaceId)
    entry.mirror.dispose()
    notify(workspaceId)
  }

  const offRuntimes = subscribeRuntimes(() => {
    for (const [workspaceId, entry] of [...entries]) {
      if (tryRuntimeFor(workspaceId) !== entry.runtime) drop(workspaceId)
    }
    // Workspaces that just opened: let their subscribers make a mirror.
    for (const workspaceId of listeners.keys()) {
      if (!entries.has(workspaceId) && tryRuntimeFor(workspaceId)) notify(workspaceId)
    }
    for (const listener of [...everyListeners]) listener()
  })

  const entryOf = (workspaceId: string): Entry<S> | null => {
    const runtime = tryRuntimeFor(workspaceId)
    if (!runtime) return null
    const existing = entries.get(workspaceId)
    if (existing?.runtime === runtime) return existing
    if (existing) drop(workspaceId)
    const mirror = createWorkspaceSettingsMirror(runtime.settings, table)
    const entry: Entry<S> = { runtime, mirror, values: mirror.getAll() }
    mirror.subscribe((values) => {
      entry.values = values
      notify(workspaceId)
    })
    entries.set(workspaceId, entry)
    return entry
  }

  return {
    of: (workspaceId) => entryOf(workspaceId)?.mirror ?? null,
    values: (workspaceId) => entryOf(workspaceId)?.values ?? table.defaults,
    subscribe(listener, workspaceId) {
      if (workspaceId === undefined) {
        everyListeners.add(listener)
        return () => { everyListeners.delete(listener) }
      }
      let set = listeners.get(workspaceId)
      if (!set) listeners.set(workspaceId, (set = new Set()))
      set.add(listener)
      return () => {
        set.delete(listener)
        if (set.size === 0) listeners.delete(workspaceId)
      }
    },
    dispose() {
      offRuntimes()
      for (const workspaceId of [...entries.keys()]) drop(workspaceId)
      listeners.clear()
      everyListeners.clear()
    },
  }
}
