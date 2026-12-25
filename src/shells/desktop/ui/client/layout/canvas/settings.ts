// The settings the canvas reads: client settings (grid, snapping, ...) and
// those of the machine a workspace is on. The client shell installs its
// stores; until then defaults apply.

import { machineSettingsTable, type MachineSettingKey, type MachineSettings } from '@panels/settings'
import { clientSettingsTable, type ClientSettingKey, type ClientSettings } from '../../../../settings'
import type { ClientSettingsStore, MachineSettingsMirror } from '@kernel/settings/client'

type WorkspaceSource = Pick<MachineSettingsMirror<MachineSettings>, 'get' | 'subscribe'>

/** The kernel settings stores, as the shell holds them. */
export interface CanvasSettingsSources {
  client: Pick<ClientSettingsStore<ClientSettings>, 'get' | 'subscribe'> & Partial<Pick<ClientSettingsStore<ClientSettings>, 'set'>>
  workspace?(workspaceId: string): WorkspaceSource | null
}

let sources: CanvasSettingsSources | null = null
let stopClient: () => void = () => {}
const listeners = new Set<() => void>()

const emit = () => {
  for (const listener of [...listeners]) listener()
}

export function installCanvasSettings(next: CanvasSettingsSources | null): void {
  stopClient()
  sources = next
  stopClient = next ? next.client.subscribe(emit) : () => {}
  emit()
}

export function canvasSetting<K extends ClientSettingKey>(key: K): ClientSettings[K] {
  return sources ? sources.client.get(key) : clientSettingsTable.defaults[key]
}

export function setCanvasSetting<K extends ClientSettingKey>(key: K, value: ClientSettings[K]): void {
  sources?.client.set?.(key, value)
}

export function workspaceSetting<K extends MachineSettingKey>(workspaceId: string, key: K): MachineSettings[K] {
  const source = sources?.workspace?.(workspaceId)
  return source ? source.get(key) : machineSettingsTable.defaults[key]
}

/** Fires on any client settings change or a new install. */
export function subscribeCanvasSettings(listener: () => void): () => void {
  return subscribeSources(listener)
}

/** The installed settings of the machine a workspace is on, null without one. */
export function workspaceSettingsSource(workspaceId: string): WorkspaceSource | null {
  return sources?.workspace?.(workspaceId) ?? null
}

function subscribeSources(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}
