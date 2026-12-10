// The browser's own keys: fixed keys, not bindings. One table read by main
// (keys pressed inside a page), the browser view (keys in its chrome) and the
// browser panel's command key hints. `command` is the keyboard's primary
// modifier (Cmd on a Mac keyboard, Ctrl elsewhere). Pure.

import { shortcutMatches, storedShortcut, type ShortcutKeyEvent, type StoredShortcut } from '@kernel/interaction/contract'
import type { BrowserShortcutAction } from './pageBridge'

export const BROWSER_KEYS: Readonly<Record<BrowserShortcutAction, StoredShortcut>> = {
  reload: storedShortcut('r', { command: true }),
  reloadHard: storedShortcut('r', { command: true, shift: true }),
  back: storedShortcut('[', { command: true }),
  forward: storedShortcut(']', { command: true }),
  focusUrl: storedShortcut('l', { command: true }),
}

/** The browser key a press names on this keyboard, or null. */
export function browserShortcutFor(event: ShortcutKeyEvent, mac: boolean): BrowserShortcutAction | null {
  for (const [action, key] of Object.entries(BROWSER_KEYS) as [BrowserShortcutAction, StoredShortcut][]) {
    if (shortcutMatches(event, key, mac)) return action
  }
  return null
}
