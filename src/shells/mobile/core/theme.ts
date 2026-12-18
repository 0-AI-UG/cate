// The active theme for the app (architecture 15): this device's Appearance
// settings (`activeThemeId`, default Graphite) resolved as every client
// resolves them (`resolveTheme`), with the app's light or dark appearance
// standing in for the OS preference when the selection follows the system.
// Its colors go to the app as `#rrggbbaa`, which Swift reads without a CSS
// parser.

import { TERMINAL_ANSI_KEYS, mergeThemeApp, resolveTheme, type Theme } from '@kernel/interaction/contract'
import { worktreePalette } from '@workspace/repository/contract'
import type { MobileTheme } from '../contract'
import type { MobileClient } from './boot'

const hex2 = (n: number) => Math.round(Math.min(255, Math.max(0, n))).toString(16).padStart(2, '0')

/** A theme color (`#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()`
 *  or an `r g b` triple) as `#rrggbbaa`; null for anything else. */
export function colorHex(value: string): string | null {
  const text = value.trim().toLowerCase()
  const hex = /^#([0-9a-f]{3,8})$/.exec(text)?.[1]
  if (hex) {
    if (hex.length === 3 || hex.length === 4) return `#${[...hex].map((d) => d + d).join('')}${hex.length === 3 ? 'ff' : ''}`
    if (hex.length === 6) return `#${hex}ff`
    if (hex.length === 8) return `#${hex}`
    return null
  }
  const parts = (/^rgba?\(([^)]*)\)$/.exec(text)?.[1] ?? text).split(/[\s,/]+/).filter(Boolean)
  if (parts.length !== 3 && parts.length !== 4) return null
  const numbers = parts.map((part) => (part.endsWith('%') ? Number(part.slice(0, -1)) / 100 : Number(part)))
  if (numbers.some((n) => !Number.isFinite(n))) return null
  const [r, g, b, a = 1] = numbers
  return `#${hex2(r)}${hex2(g)}${hex2(b)}${hex2(a * 255)}`
}

function colorsOf(entries: Iterable<[string, string | undefined]>): Record<string, string> {
  const out: Record<string, string> = {}
  for (const [key, value] of entries) {
    const color = value === undefined ? null : colorHex(value)
    if (color) out[key] = color
  }
  return out
}

function ansiOf(values: readonly string[]): string[] {
  const colors = values.map(colorHex)
  return colors.every((color) => color !== null) ? colors as string[] : []
}

/** The theme as the app reads it. */
export function mobileThemeOf(theme: Theme): MobileTheme {
  const { terminal } = theme
  return {
    id: theme.id,
    name: theme.name,
    appearance: theme.type,
    colors: colorsOf(Object.entries(mergeThemeApp(theme))),
    terminal: colorsOf([
      ['background', terminal.background],
      ['foreground', terminal.foreground],
      ['cursor', terminal.cursor],
      ['selectionBackground', terminal.selectionBackground],
    ]),
    ansi: ansiOf(TERMINAL_ANSI_KEYS.map((key) => terminal[key])),
    palette: worktreePalette(theme).flatMap(({ key, color }) => {
      const hex = colorHex(color)
      return hex ? [{ key, color: hex }] : []
    }),
  }
}

export interface MobileAppearance {
  /** The active theme. */
  theme(): Theme
  /** The app's appearance (its color scheme): what `system` follows. */
  setDark(dark: boolean): void
  subscribe(listener: () => void): () => void
}

export function createMobileAppearance(client: MobileClient): MobileAppearance {
  // Dark until the app says otherwise: the default theme is dark.
  let dark = true
  const listeners = new Set<() => void>()
  return {
    theme: () => resolveTheme({
      customThemes: client.settings.get('customThemes'),
      systemDarkThemeId: client.settings.get('systemDarkThemeId'),
      systemLightThemeId: client.settings.get('systemLightThemeId'),
    }, client.settings.get('activeThemeId'), dark),
    setDark(next) {
      if (next === dark) return
      dark = next
      for (const listener of [...listeners]) listener()
    },
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
  }
}
