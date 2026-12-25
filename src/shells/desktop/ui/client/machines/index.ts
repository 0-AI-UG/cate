import { useSyncExternalStore } from 'react'
import type { MachineList, MachineListSnapshot } from '@client/machines'

/** The device's machines, the workspaces the sidebar shows, the recent ones
 *  and the open ones. */
export function useMachineList(list: MachineList): MachineListSnapshot {
  return useSyncExternalStore(list.subscribe, list.getSnapshot)
}
