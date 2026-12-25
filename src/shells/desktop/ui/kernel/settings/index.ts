// React access to settings for every settings page and view.
// Client settings come from the store the shell installs; machine settings
// from a mirror of each machine's `settings` capability, made on first use
// and dropped when this client leaves the machine.

import { useSyncExternalStore } from 'react'
import { machineSettingsTable, type MachineSettingKey, type MachineSettings } from '@panels/settings'
import { clientSettingsTable, type ClientSettingKey, type ClientSettings } from '../../../settings'
import { createMachineSettingsMirrors, type ClientSettingsStore, type MachineSettingsMirror } from '@kernel/settings/client'

// --- Client settings -------------------------------------------------------

let clientStore: ClientSettingsStore<ClientSettings> | null = null
const clientListeners = new Set<() => void>()
let unsubscribeClient: () => void = () => {}

const notifyClient = (): void => { for (const l of [...clientListeners]) l() }

/** The shell installs the device's client settings store once at start. */
export function installClientSettings(store: ClientSettingsStore<ClientSettings> | null): void {
  unsubscribeClient()
  clientStore = store
  unsubscribeClient = store ? store.subscribe(notifyClient) : () => {}
  notifyClient()
}

export function clientSettings(): ClientSettingsStore | null {
  return clientStore
}

const subscribeClient = (listener: () => void): (() => void) => {
  clientListeners.add(listener)
  return () => { clientListeners.delete(listener) }
}

export function getClientSetting<K extends ClientSettingKey>(key: K): ClientSettings[K] {
  return clientStore ? clientStore.get(key) : clientSettingsTable.defaults[key]
}

/** Returns false for an invalid value or when no store is installed. */
export function setClientSetting<K extends ClientSettingKey>(key: K, value: ClientSettings[K]): boolean {
  return clientStore?.set(key, value) ?? false
}

export function useClientSetting<K extends ClientSettingKey>(key: K): ClientSettings[K] {
  return useSyncExternalStore(subscribeClient, () => getClientSetting(key))
}

// --- Machine settings ------------------------------------------------------

const mirrors = createMachineSettingsMirrors(machineSettingsTable)

/** The settings mirror of a machine, or null when this client has none. */
export function machineSettingsFor(machineKey: string): MachineSettingsMirror<MachineSettings> | null {
  return mirrors.of(machineKey)
}

const noop = () => () => {}

/** All of a machine's settings; the defaults while they are not known. */
export function useMachineSettings(machineKey: string | null | undefined): MachineSettings {
  return useSyncExternalStore(
    machineKey ? (l) => mirrors.subscribe(l, machineKey) : noop,
    () => (machineKey ? mirrors.values(machineKey) : machineSettingsTable.defaults),
  )
}

/** Whether the machine said its settings: until then they read as defaults. */
export function useMachineSettingsKnown(machineKey: string): boolean {
  return useSyncExternalStore((l) => mirrors.subscribe(l, machineKey), () => mirrors.known(machineKey))
}

export function useMachineSetting<K extends MachineSettingKey>(
  machineKey: string | null | undefined,
  key: K,
): MachineSettings[K] {
  return useMachineSettings(machineKey)[key]
}

/** Edits one setting of a machine, for everyone on it. Rejects when this
 *  client has no connection to it, the value is invalid or it refuses it. */
export async function setMachineSetting<K extends MachineSettingKey>(
  machineKey: string,
  key: K,
  value: MachineSettings[K],
): Promise<void> {
  const mirror = machineSettingsFor(machineKey)
  if (!mirror) throw new Error('Not connected to this computer.')
  await mirror.set(key, value)
}
