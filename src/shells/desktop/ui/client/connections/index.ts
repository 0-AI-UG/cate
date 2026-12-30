import { useEffect, useState, useSyncExternalStore } from 'react'
import { subscribeProxies, tryWorkspaceFor } from '@kernel/rpc/client'
import { cachedWorkspaceRoot, readWorkspaceRoot, type ConnectionState, type MachineConnection, type WorkspaceConnection } from '@client/connections'

const NONE: ConnectionState = { kind: 'closed' }
const noop = () => () => {}

/** The state of a workspace's or a machine's connection; `closed` without one. */
export function useConnectionState(connection: WorkspaceConnection | MachineConnection | null | undefined): ConnectionState {
  return useSyncExternalStore(connection?.subscribe ?? noop, connection?.getState ?? (() => NONE))
}

/** The workspace's canonical root as the runtime reports it (`workspace.info`),
 *  '' until known. Compare workspace paths against this, never the root a
 *  local entry was opened with (it may run through a symlink). */
export function useWorkspaceRoot(workspaceId: string | null | undefined): string {
  const [root, setRoot] = useState(() => workspaceId ? cachedWorkspaceRoot(tryWorkspaceFor(workspaceId)) : '')
  useEffect(() => {
    setRoot('')
    if (!workspaceId) return
    let alive = true
    let current: ReturnType<typeof tryWorkspaceFor> = null
    const load = () => {
      const runtime = tryWorkspaceFor(workspaceId)
      if (runtime === current) return
      current = runtime
      setRoot(cachedWorkspaceRoot(runtime))
      if (!runtime) return
      void readWorkspaceRoot(runtime).then((loaded) => {
        if (alive && runtime === current) setRoot(loaded)
      }, () => { if (runtime === current) current = null })
    }
    load()
    const off = subscribeProxies(load)
    return () => { alive = false; off() }
  }, [workspaceId])
  return root
}
