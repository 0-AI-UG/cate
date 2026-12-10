import { useEffect, useState, useSyncExternalStore } from 'react'
import { subscribeRuntimes, tryRuntimeFor } from '@kernel/rpc/client'
import { cachedWorkspaceRoot, readWorkspaceRoot, type ConnectionState, type WorkspaceConnection } from '@client/connections'

const NONE: ConnectionState = { kind: 'closed' }
const noop = () => () => {}

/** The connection's state; `closed` without a connection. */
export function useConnectionState(connection: WorkspaceConnection | null | undefined): ConnectionState {
  return useSyncExternalStore(connection?.subscribe ?? noop, connection?.getState ?? (() => NONE))
}

/** The workspace's canonical root as its runtime reports it (`workspace.info`),
 *  '' until known. Compare workspace paths against this, never the root a
 *  local entry was opened with (it may run through a symlink). */
export function useWorkspaceRoot(workspaceId: string | null | undefined): string {
  const [root, setRoot] = useState(() => workspaceId ? cachedWorkspaceRoot(tryRuntimeFor(workspaceId)) : '')
  useEffect(() => {
    setRoot('')
    if (!workspaceId) return
    let alive = true
    let current: ReturnType<typeof tryRuntimeFor> = null
    const load = () => {
      const runtime = tryRuntimeFor(workspaceId)
      if (runtime === current) return
      current = runtime
      setRoot(cachedWorkspaceRoot(runtime))
      if (!runtime) return
      void readWorkspaceRoot(runtime).then((loaded) => {
        if (alive && runtime === current) setRoot(loaded)
      }, () => { if (runtime === current) current = null })
    }
    load()
    const off = subscribeRuntimes(load)
    return () => { alive = false; off() }
  }, [workspaceId])
  return root
}
