// Webview wiring (the `webview` and `pageDriver` features): each connected
// workspace's network policy is prepared in main (native networking or its
// protected loopback proxy) before any of its webviews mounts; views use that
// partition; and page operations the runtime sends to this client run on its
// mounted pages.

import { useSyncExternalStore } from 'react'
import { eachConnection, type Connections } from '@client/connections'
import { installBrowserPageBridge, installBrowserPartitions } from '@services/browser/desktop/renderer'
import type { BrowserPageBridge } from '@services/browser/contract'
import { createLogger } from '@kernel/log/contract'
import type { DesktopApi } from '../contract'

const log = createLogger('webviews')

export interface WebviewPartitions {
  /** The prepared partition of an open workspace, or null until it is ready. */
  partition(workspaceId: string): string | null
  /** Workspaces whose webviews may mount now. */
  ready(): readonly string[]
  /** The open workspace a prepared partition belongs to. */
  workspaceOf(partition: string): string | null
  subscribe(listener: () => void): () => void
  dispose(): void
}

/** Prepares a partition for each connection once it first connects. */
export function prepareWebviewPartitions(api: DesktopApi, connections: Connections): WebviewPartitions {
  const partitions = new Map<string, string>()
  const listeners = new Set<() => void>()
  let ready: readonly string[] = []
  const changed = () => {
    ready = [...partitions.keys()]
    for (const listener of [...listeners]) listener()
  }

  const stop = eachConnection(connections, (connection) => {
    const { workspaceId, machine } = connection
    let closed = false
    let preparing = false
    const prepare = () => {
      if (preparing || partitions.has(workspaceId) || connection.state.kind !== 'connected') return
      preparing = true
      machine.api.runtime.info()
        .then(async ({ machineId }) => {
          const partition = await api.web.partitionFor({ machineId, workspaceId: connection.idOnMachine, reachesClientNetwork: machine.reachesClientNetwork })
          if (closed) return void api.web.release(partition)
          partitions.set(workspaceId, partition)
          changed()
        })
        .catch((err: unknown) => log.warn('no browser partition for %s: %s', workspaceId, err))
        .finally(() => { preparing = false })
    }
    const off = connection.subscribe(prepare)
    prepare()
    return () => {
      closed = true
      off()
      const partition = partitions.get(workspaceId)
      if (!partition) return
      partitions.delete(workspaceId)
      changed()
      void api.web.release(partition).catch(() => {})
    }
  })

  return {
    partition: (workspaceId) => partitions.get(workspaceId) ?? null,
    ready: () => ready,
    workspaceOf: (partition) => [...partitions].find(([, name]) => name === partition)?.[0] ?? null,
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    dispose() {
      stop()
      listeners.clear()
    },
  }
}

export function useWebviewReadyWorkspaces(partitions: WebviewPartitions): readonly string[] {
  return useSyncExternalStore(partitions.subscribe, partitions.ready)
}

/** Browser partitions and the page bridge. */
export function installWebviewHosts(partitions: WebviewPartitions, bridge: BrowserPageBridge | undefined): () => void {
  // Browser views wait for their partition (a reconnect or a re-run boot
  // can briefly leave a mounted view without one).
  installBrowserPartitions({ partition: (workspaceId) => partitions.partition(workspaceId), subscribe: partitions.subscribe })
  installBrowserPageBridge(bridge ?? null)
  return () => {
    installBrowserPartitions(null)
    installBrowserPageBridge(null)
  }
}
