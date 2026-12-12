// React access to settings for every settings page and view (section 8).
// Client settings come from the store the shell installs; workspace settings
// from a mirror of each open workspace's `settings` capability, made on first
// use and dropped when the workspace's runtime goes.

import { useSyncExternalStore } from 'react'
import { workspaceSettingsTable, type WorkspaceSettingKey, type WorkspaceSettings } from '@panels/settings'
import { clientSettingsTable, type ClientSettingKey, type ClientSettings } from '../../../settings'
import { createWorkspaceSettingsMirrors, type ClientSettingsStore, type WorkspaceSettingsMirror } from '@kernel/settings/client'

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

// --- Workspace settings ----------------------------------------------------

const mirrors = createWorkspaceSettingsMirrors(workspaceSettingsTable)

/** The settings mirror of an open workspace, or null when it is not open. */
export function workspaceSettingsFor(workspaceId: string): WorkspaceSettingsMirror<WorkspaceSettings> | null {
  return mirrors.of(workspaceId)
}

const noop = () => () => {}

/** All of a workspace's settings; the defaults while it is not open. */
export function useWorkspaceSettings(workspaceId: string | null | undefined): WorkspaceSettings {
  return useSyncExternalStore(
    workspaceId ? (l) => mirrors.subscribe(l, workspaceId) : noop,
    () => (workspaceId ? mirrors.values(workspaceId) : workspaceSettingsTable.defaults),
  )
}

export function useWorkspaceSetting<K extends WorkspaceSettingKey>(
  workspaceId: string | null | undefined,
  key: K,
): WorkspaceSettings[K] {
  return useWorkspaceSettings(workspaceId)[key]
}

/** Edits one workspace setting for everyone in the workspace. Rejects when the
 *  workspace is not open, the value is invalid or the runtime refuses it. */
export async function setWorkspaceSetting<K extends WorkspaceSettingKey>(
  workspaceId: string,
  key: K,
  value: WorkspaceSettings[K],
): Promise<void> {
  const mirror = workspaceSettingsFor(workspaceId)
  if (!mirror) throw new Error(`Workspace ${workspaceId} is not open`)
  await mirror.set(key, value)
}
