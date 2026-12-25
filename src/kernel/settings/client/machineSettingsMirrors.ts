// The settings mirror of every connected machine, for one client: made on
// first use from the machine's proxy (the runtime slot) and dropped when that
// goes. Each shell keeps one, over the composed machine table.

import { subscribeRuntimes, tryMachineFor } from '@kernel/rpc/client'
import type { MachineProxy } from '@kernel/rpc/contract'
import type { SettingsTable } from '../contract'
import { createMachineSettingsMirror, type MachineSettingsMirror } from './machineSettingsMirror'

export interface MachineSettingsMirrors<S extends object> {
  /** The mirror of a machine, or null when this client has none. */
  of(machineKey: string): MachineSettingsMirror<S> | null
  /** All of a machine's settings, the same object until they change; the
   *  defaults while there is no such machine. */
  values(machineKey: string): S
  /** Whether the machine said its settings, so `values` are not the defaults. */
  known(machineKey: string): boolean
  /** Calls `listener` when the settings of `machineKey` change or it
   *  comes or goes; without one, on every machine's. */
  subscribe(listener: () => void, machineKey?: string): () => void
  dispose(): void
}

interface Entry<S extends object> {
  machine: MachineProxy
  mirror: MachineSettingsMirror<S>
  values: S
}

export function createMachineSettingsMirrors<S extends object>(table: SettingsTable<S>): MachineSettingsMirrors<S> {
  const entries = new Map<string, Entry<S>>()
  const listeners = new Map<string, Set<() => void>>()
  const everyListeners = new Set<() => void>()

  const notify = (machineKey: string): void => {
    for (const listener of [...(listeners.get(machineKey) ?? [])]) listener()
    for (const listener of [...everyListeners]) listener()
  }

  const drop = (machineKey: string): void => {
    const entry = entries.get(machineKey)
    if (!entry) return
    entries.delete(machineKey)
    entry.mirror.dispose()
    notify(machineKey)
  }

  const offRuntimes = subscribeRuntimes(() => {
    for (const [machineKey, entry] of [...entries]) {
      if (tryMachineFor(machineKey) !== entry.machine) drop(machineKey)
      else entry.mirror.reopen()
    }
    // Machines that just came: let their subscribers make a mirror.
    for (const machineKey of listeners.keys()) {
      if (!entries.has(machineKey) && tryMachineFor(machineKey)) notify(machineKey)
    }
    for (const listener of [...everyListeners]) listener()
  })

  const entryOf = (machineKey: string): Entry<S> | null => {
    const machine = tryMachineFor(machineKey)
    if (!machine) return null
    const existing = entries.get(machineKey)
    if (existing?.machine === machine) return existing
    if (existing) drop(machineKey)
    const mirror = createMachineSettingsMirror(machine.settings, table)
    const entry: Entry<S> = { machine, mirror, values: mirror.getAll() }
    mirror.subscribe((values) => {
      entry.values = values
      notify(machineKey)
    })
    entries.set(machineKey, entry)
    return entry
  }

  return {
    of: (machineKey) => entryOf(machineKey)?.mirror ?? null,
    values: (machineKey) => entryOf(machineKey)?.values ?? table.defaults,
    known: (machineKey) => entryOf(machineKey)?.mirror.known() ?? false,
    subscribe(listener, machineKey) {
      if (machineKey === undefined) {
        everyListeners.add(listener)
        return () => { everyListeners.delete(listener) }
      }
      let set = listeners.get(machineKey)
      if (!set) listeners.set(machineKey, (set = new Set()))
      set.add(listener)
      return () => {
        set.delete(listener)
        if (set.size === 0) listeners.delete(machineKey)
      }
    },
    dispose() {
      offRuntimes()
      for (const machineKey of [...entries.keys()]) drop(machineKey)
      listeners.clear()
      everyListeners.clear()
    },
  }
}
