// The React side of the shortcut registry: every key the desktop UI shows
// (menu rows, tooltips, the palette, button hints) is an action's key read
// here, so it follows edits in Settings and a cleared binding shows no key.
// Draw keys with `Keys` / `ActionKeys` (components/Keys.tsx); a key that no
// action binds (a dialog's Esc) is a fixed `StoredShortcut` drawn the same way.

import { useCallback, useSyncExternalStore } from 'react'
import { actionSpec, shortcutRegistry, subscribeShortcuts, type ResolvedShortcuts } from '@kernel/interaction'
import { displayString, type ActionId, type StoredShortcut } from '@kernel/interaction/contract'
import { isMacKeyboard } from '../platform'

/** Resolved bindings of the installed registry; re-renders on edits. */
export function useResolvedShortcuts(): ResolvedShortcuts {
  return useSyncExternalStore(subscribeShortcuts, () => shortcutRegistry().resolved())
}

/** An action's key: its binding, else the key its panel handles itself
 *  (`keyHint`); null when it has neither. */
export function actionShortcut(shortcuts: ResolvedShortcuts, action: ActionId | undefined): StoredShortcut | null {
  if (!action) return null
  const binding = shortcuts[action]
  if (binding?.key) return binding
  return actionSpec(action)?.keyHint ?? null
}

/** `actionShortcut` against the live registry. */
export function useActionShortcut(): (action: ActionId | undefined) => StoredShortcut | null {
  const shortcuts = useResolvedShortcuts()
  return useCallback((action) => actionShortcut(shortcuts, action), [shortcuts])
}

/** An action's key as one string on this keyboard (`⌘K`, `Ctrl+K`), for
 *  text that cannot hold key caps (a menu row's end). */
export function useActionKeyLabel(): (action: ActionId | undefined) => string | null {
  const shortcutOf = useActionShortcut()
  return useCallback((action) => {
    const shortcut = shortcutOf(action)
    return shortcut ? displayString(shortcut, isMacKeyboard()) : null
  }, [shortcutOf])
}

/** A fixed key as one string on this keyboard. */
export function keyLabel(shortcut: StoredShortcut): string {
  return displayString(shortcut, isMacKeyboard())
}
