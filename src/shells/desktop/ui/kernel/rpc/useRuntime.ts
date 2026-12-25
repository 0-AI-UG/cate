import { useSyncExternalStore } from 'react'
import type { MachineProxy, RuntimeProxy } from '@kernel/rpc/contract'
import { runtimesVersion, subscribeRuntimes, tryMachineFor, tryRuntimeFor } from '@kernel/rpc/client'

/** The typed proxy of a workspace's runtime, or null while the workspace is
 *  not open. Re-renders when runtimes appear or go. */
export function useRuntime(workspaceId: string | null | undefined): RuntimeProxy | null {
  useSyncExternalStore(subscribeRuntimes, runtimesVersion)
  return workspaceId ? tryRuntimeFor(workspaceId) : null
}

/** The typed proxy of a machine, or null while this client is not connecting
 *  to it. Re-renders when machines appear or go. */
export function useMachine(machineKey: string | null | undefined): MachineProxy | null {
  useSyncExternalStore(subscribeRuntimes, runtimesVersion)
  return machineKey ? tryMachineFor(machineKey) : null
}
