// The client settings the canvas reads (grid, snapping, ...). The client shell
// installs its store; until then defaults apply.

import { clientSettingsTable, type ClientSettingKey, type ClientSettings } from '../../../../settings'
import type { ClientSettingsStore } from '@kernel/settings/client'

/** The kernel settings store, as the shell holds it. */
export interface CanvasSettingsSources {
  client: Pick<ClientSettingsStore<ClientSettings>, 'get' | 'subscribe'>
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

/** Fires on any client settings change or a new install. */
export function subscribeCanvasSettings(listener: () => void): () => void {
  return subscribeSources(listener)
}

function subscribeSources(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}
