// How this device names machines and workspaces. A workspace's id on this
// client is its machine's key and its id there: the same folder on two
// machines is two workspaces, so everything kept by workspace id (window
// layouts, viewports, cookies) is kept apart. Nothing else builds or reads
// these.

import { machineKey } from '@runtime/daemon/contract'
import type { MachineTarget } from '@client/connections'

/** The key of this computer. */
export const THIS_MACHINE = 'this'

const pairedKey = (machineId: string): string => `paired:${machineId}`

export function keyOf(target: MachineTarget): string {
  switch (target.kind) {
    case 'this': return THIS_MACHINE
    case 'paired': return pairedKey(target.machineId)
    default: return machineKey(target)
  }
}

export const workspaceIdOn = (machine: string, idOnMachine: string): string => `${machine}/${idOnMachine}`

/** A workspace of a paired machine, as the machine's pushes name it. */
export const pairedWorkspaceId = (machineId: string, id: string): string => workspaceIdOn(pairedKey(machineId), id)

/** The key of the machine a workspace is on. */
export const machineOf = (workspaceId: string): string => workspaceId.slice(0, workspaceId.lastIndexOf('/'))

export const idOnMachine = (workspaceId: string): string => workspaceId.slice(workspaceId.lastIndexOf('/') + 1)
