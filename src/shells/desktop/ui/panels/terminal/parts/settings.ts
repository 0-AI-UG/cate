// The client settings a terminal view reads. The shell installs the client's
// settings store once (`installTerminalViewSettings`); until then views use
// the defaults.

import { useSyncExternalStore } from 'react'
import { clientSettingsTable, type ClientSettings } from '../../../../settings'
import { CODE_FONT } from '../../../kernel/codeFont'

export interface TerminalSettingsSource {
  getAll(): ClientSettings
  subscribe(listener: () => void): () => void
}

let source: TerminalSettingsSource | null = null
const installListeners = new Set<() => void>()

export function installTerminalViewSettings(next: TerminalSettingsSource | null): void {
  source = next
  for (const listener of [...installListeners]) listener()
}

export function terminalViewSettings(): ClientSettings {
  return source?.getAll() ?? clientSettingsTable.defaults
}

/** What an xterm takes from the settings. */
export interface TerminalOptionsFromSettings {
  fontFamily: string
  fontSize: number
  /** WCAG AA: lifts dim theme text to a readable contrast. */
  minimumContrastRatio: number
  cursorBlink: boolean
  macOptionIsMeta: boolean
}

export function terminalOptions(settings: ClientSettings): TerminalOptionsFromSettings {
  return {
    ...CODE_FONT,
    minimumContrastRatio: 4.5,
    // Each blink wakes the compositor.
    cursorBlink: false,
    macOptionIsMeta: settings.terminalOptionIsMeta,
  }
}

const sameOptions = (a: TerminalOptionsFromSettings, b: TerminalOptionsFromSettings) =>
  (Object.keys(a) as (keyof TerminalOptionsFromSettings)[]).every((key) => a[key] === b[key])

let cached: TerminalOptionsFromSettings = terminalOptions(terminalViewSettings())
const read = (): TerminalOptionsFromSettings => {
  const next = terminalOptions(terminalViewSettings())
  if (!sameOptions(next, cached)) cached = next
  return cached
}

const subscribe = (listener: () => void): (() => void) => {
  let off = source?.subscribe(listener) ?? (() => {})
  const onInstall = () => {
    off()
    off = source?.subscribe(listener) ?? (() => {})
    listener()
  }
  installListeners.add(onInstall)
  return () => {
    off()
    installListeners.delete(onInstall)
  }
}

export function useTerminalOptions(): TerminalOptionsFromSettings {
  return useSyncExternalStore(subscribe, read)
}
