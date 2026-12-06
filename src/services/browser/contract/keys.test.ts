import { describe, expect, it } from 'vitest'
import { browserShortcutFor } from './keys'

const press = (key: string, code: string, mods: { metaKey?: boolean; ctrlKey?: boolean; shiftKey?: boolean } = {}) =>
  ({ key, code, metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, ...mods })

describe('browser key table', () => {
  it('uses Cmd on a Mac keyboard and Ctrl elsewhere', () => {
    expect(browserShortcutFor(press('r', 'KeyR', { metaKey: true }), true)).toBe('reload')
    expect(browserShortcutFor(press('r', 'KeyR', { ctrlKey: true }), true)).toBeNull()
    expect(browserShortcutFor(press('r', 'KeyR', { ctrlKey: true }), false)).toBe('reload')
    expect(browserShortcutFor(press('r', 'KeyR', { metaKey: true }), false)).toBeNull()
  })

  it('maps every browser key', () => {
    const cmd = { metaKey: true }
    expect(browserShortcutFor(press('R', 'KeyR', { ...cmd, shiftKey: true }), true)).toBe('reloadHard')
    expect(browserShortcutFor(press('l', 'KeyL', cmd), true)).toBe('focusUrl')
    expect(browserShortcutFor(press('[', 'BracketLeft', cmd), true)).toBe('back')
    expect(browserShortcutFor(press(']', 'BracketRight', cmd), true)).toBe('forward')
    expect(browserShortcutFor(press('L', 'KeyL', { ...cmd, shiftKey: true }), true)).toBeNull()
  })
})
