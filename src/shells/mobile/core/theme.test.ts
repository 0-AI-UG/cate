import { expect, it } from 'vitest'
import { BUILT_IN_BY_ID, DEFAULT_DARK_THEME_ID } from '@kernel/interaction/contract'
import type { MobileClient } from './boot'
import { colorHex, createMobileAppearance, mobileThemeOf } from './theme'

it('reads every color form a theme uses as #rrggbbaa', () => {
  expect(colorHex('#abc')).toBe('#aabbccff')
  expect(colorHex('#abcd')).toBe('#aabbccdd')
  expect(colorHex('#B0B8C4')).toBe('#b0b8c4ff')
  expect(colorHex('#b0b8c440')).toBe('#b0b8c440')
  expect(colorHex('rgba(255, 255, 255, 0.07)')).toBe('#ffffff12')
  expect(colorHex('rgb(0 0 0 / 50%)')).toBe('#00000080')
  expect(colorHex('176 184 196')).toBe('#b0b8c4ff')
  expect(colorHex('red')).toBeNull()
  expect(colorHex('#12345')).toBeNull()
})

it('sends the default theme, Graphite, with its app tokens and terminal palette', () => {
  const theme = mobileThemeOf(BUILT_IN_BY_ID[DEFAULT_DARK_THEME_ID])
  expect(theme).toMatchObject({ id: 'graphite', name: 'Graphite', appearance: 'dark' })
  expect(theme.palette[0]).toEqual({ key: 'green', color: colorHex(BUILT_IN_BY_ID[DEFAULT_DARK_THEME_ID].terminal.green) })
  expect(theme.colors).toMatchObject({ 'canvas-bg': '#121212ff', 'text-primary': '#ecececff', 'focus-blue': '#b0b8c4ff', 'grid-dot': '#ffffff12' })
  expect(theme.colors['git-deleted']).toMatch(/^#[0-9a-f]{8}$/)
  expect(theme.terminal).toMatchObject({ background: '#141414ff' })
  expect(Object.keys(theme.terminal)).toHaveLength(4)
  expect(theme.ansi).toHaveLength(16)
  expect(theme.ansi[4]).toBe('#7f9cf0ff')
})

it('follows the appearance of the app while the theme setting follows the system', () => {
  const settings: Record<string, unknown> = { customThemes: [], activeThemeId: 'system', systemDarkThemeId: 'graphite', systemLightThemeId: 'one-light' }
  const appearance = createMobileAppearance({ settings: { get: (key: string) => settings[key] } } as unknown as MobileClient)
  let changes = 0
  appearance.subscribe(() => { changes++ })
  expect(appearance.theme().id).toBe('graphite')
  appearance.setDark(false)
  expect(appearance.theme().id).toBe('one-light')
  expect(changes).toBe(1)
  settings.activeThemeId = 'graphite'
  expect(appearance.theme().id).toBe('graphite')
})
