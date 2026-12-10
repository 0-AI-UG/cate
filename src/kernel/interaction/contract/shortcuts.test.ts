import { describe, expect, it } from 'vitest'
import { displayString, eventShortcut, platformShortcut, shortcutMatches, storedShortcut, type ShortcutKeyEvent } from './shortcuts'

const press = (key: string, mods: Partial<Omit<ShortcutKeyEvent, 'key'>> = {}): ShortcutKeyEvent =>
  ({ key, metaKey: false, shiftKey: false, altKey: false, ctrlKey: false, ...mods })

describe('shortcut platform rule', () => {
  const cmdK = storedShortcut('k', { command: true })
  const ctrlTab = storedShortcut('\t', { control: true })

  it('matches `command` as Cmd on a Mac keyboard and as Ctrl elsewhere', () => {
    expect(shortcutMatches(press('k', { metaKey: true }), cmdK, true)).toBe(true)
    expect(shortcutMatches(press('k', { ctrlKey: true }), cmdK, true)).toBe(false)
    expect(shortcutMatches(press('k', { ctrlKey: true }), cmdK, false)).toBe(true)
    expect(shortcutMatches(press('k', { metaKey: true }), cmdK, false)).toBe(false)
  })

  it('keeps `control` as Ctrl on both keyboards', () => {
    expect(shortcutMatches(press('Tab', { ctrlKey: true }), ctrlTab, true)).toBe(true)
    expect(shortcutMatches(press('Tab', { ctrlKey: true }), ctrlTab, false)).toBe(true)
    expect(platformShortcut(ctrlTab, false)).toEqual(storedShortcut('\t', { command: true }))
    expect(platformShortcut(ctrlTab, true)).toBe(ctrlTab)
  })

  it('names letters and digits by physical key when Option or Shift changed the character', () => {
    expect(eventShortcut(press('ß', { code: 'KeyS', altKey: true, metaKey: true }), true)).toEqual(storedShortcut('s', { command: true, option: true }))
    expect(eventShortcut(press('!', { code: 'Digit1', shiftKey: true, ctrlKey: true }), false)).toEqual(storedShortcut('1', { command: true, shift: true }))
    expect(shortcutMatches(press('¡', { code: 'Digit1', altKey: true, metaKey: true }), storedShortcut('1', { command: true, option: true }), true)).toBe(true)
    expect(eventShortcut(press('ArrowUp', { code: 'ArrowUp', metaKey: true }), true)).toEqual(storedShortcut('↑', { command: true }))
  })

  it('records Ctrl as the primary modifier off a Mac, and no binding for the Windows key', () => {
    expect(eventShortcut(press('k', { code: 'KeyK', ctrlKey: true }), false)).toEqual(cmdK)
    expect(eventShortcut(press('k', { code: 'KeyK', ctrlKey: true }), true)).toEqual(storedShortcut('k', { control: true }))
    expect(eventShortcut(press('k', { metaKey: true }), false)).toBeNull()
  })

  it('never matches a disabled binding', () => {
    expect(shortcutMatches(press('k', { metaKey: true }), storedShortcut(''), true)).toBe(false)
  })

  it('draws keys for the keyboard', () => {
    expect(displayString(storedShortcut('k', { command: true, shift: true }), true)).toBe('⇧⌘K')
    expect(displayString(storedShortcut('k', { command: true, shift: true }), false)).toBe('Ctrl+Shift+K')
    expect(displayString(ctrlTab, true)).toBe('⌃TAB')
    expect(displayString(ctrlTab, false)).toBe('Ctrl+Tab')
    expect(displayString(storedShortcut('↑', { command: true }), false)).toBe('Ctrl+Up')
    expect(displayString(storedShortcut('Backspace', { command: true }), true)).toBe('⌘⌫')
    expect(displayString(storedShortcut(''), false)).toBe('None')
  })
})
