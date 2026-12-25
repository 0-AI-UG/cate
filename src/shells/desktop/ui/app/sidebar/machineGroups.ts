// The sidebar's machines: every one this device knows, this computer first,
// each with its shown workspaces. Headings show only with several machines.

import type { MachineGroup, MachineListSnapshot } from '@client/machines'

export function machineGroups({ machines, entries }: Pick<MachineListSnapshot, 'machines' | 'entries'>): MachineGroup[] {
  return machines.map((machine) => ({ machine, entries: entries.filter((entry) => entry.machine === machine.key) }))
}
