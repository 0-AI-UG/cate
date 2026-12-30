import { useSyncExternalStore } from 'react'
import type { MachineProxy, WorkspaceProxy } from '@kernel/rpc/contract'
import { proxiesVersion, subscribeProxies, tryMachineFor, tryWorkspaceFor } from '@kernel/rpc/client'

/** The typed proxy of a workspace, or null while the workspace is
 *  not open. Re-renders when workspaces appear or go. */
export function useWorkspace(workspaceId: string | null | undefined): WorkspaceProxy | null {
  useSyncExternalStore(subscribeProxies, proxiesVersion)
  return workspaceId ? tryWorkspaceFor(workspaceId) : null
}

/** The typed proxy of a machine, or null while this client is not connecting
 *  to it. Re-renders when machines appear or go. */
export function useMachine(machineKey: string | null | undefined): MachineProxy | null {
  useSyncExternalStore(subscribeProxies, proxiesVersion)
  return machineKey ? tryMachineFor(machineKey) : null
}
