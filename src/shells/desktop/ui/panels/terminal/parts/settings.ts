// The client settings a terminal view reads. The shell installs the client's
// settings store once (`installTerminalViewSettings`); until then views use
// the defaults.

import { useSyncExternalStore } from 'react'
import { clientSettingsTable, type ClientSettings } from '../../../../settings'

export interface TerminalSettingsSource {
  getAll(): ClientSettings
  subscribe(listener: () => void): () => void
}

const DEFAULT_FONT_FAMILY = 'Menlo, Monaco, "Courier New", monospace'
const DEFAULT_FONT_SIZE = 13

let source: TerminalSettingsSource | null = null
const installListeners = new Set<() => void>()

export function installTerminalViewSettings(next: TerminalSettingsSource | null): void {
  source = next
  for (const listener of [...installListeners]) listener()
}

export function terminalViewSettings(): ClientSettings {
  return source?.getAll() ?? clientSettingsTable.defaults
}

function resolveFontFamily(raw: string): string {
  return (typeof raw === 'string' ? raw.trim() : '') || DEFAULT_FONT_FAMILY
}

const resolveFontSize = (size: number): number => (Number.isFinite(size) && size > 0 ? Math.max(1, Math.min(size, 32)) : DEFAULT_FONT_SIZE)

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
    fontFamily: resolveFontFamily(settings.editorFontFamily),
    fontSize: resolveFontSize(settings.editorFontSize),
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
