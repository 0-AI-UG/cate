// Key caps: how every key is drawn next to a label (tooltips, the palette,
// pickers, dialog footers). `ActionKeys` draws an action's current key, read
// through the shortcut registry (shortcuts/hooks.ts); `Keys` draws a fixed one.

import type { ReactNode } from 'react'
import { shortcutParts, storedShortcut, type ActionId, type StoredShortcut } from '@kernel/interaction/contract'
import { isMacKeyboard } from '../platform'
import { useActionShortcut } from '../shortcuts/hooks'
import { ACTION_KEYS_ATTRIBUTE } from './dialogLayers'

/** Esc, the fixed key that closes a dialog, popover or overlay. */
export const ESCAPE_KEY = storedShortcut('Escape')

/** A key cap: a quiet tinted chip, no border. */
export function Kbd({ children }: { children: ReactNode }): JSX.Element {
  return (
    <kbd className="pointer-events-none inline-flex h-[18px] min-w-[18px] select-none items-center justify-center rounded px-1 font-sans text-[10.5px] font-medium leading-none text-primary bg-[color-mix(in_srgb,var(--text-primary)_9%,transparent)]">
      {children}
    </kbd>
  )
}

/** A binding as key caps (`⇧` `⌘` `K`); nothing for a disabled one. */
export function Keys({ shortcut, className = '' }: { shortcut: StoredShortcut; className?: string }): JSX.Element | null {
  const parts = shortcutParts(shortcut, isMacKeyboard())
  if (parts.length === 0) return null
  return <span className={`inline-flex shrink-0 items-center gap-0.5 ${className}`}>{parts.map((part, n) => <Kbd key={n}>{part}</Kbd>)}</span>
}

/** An action's current key as key caps; nothing when it has none. */
export function ActionKeys({ action, className = '' }: { action: ActionId; className?: string }): JSX.Element | null {
  const shortcut = useActionShortcut()(action)
  const parts = shortcut ? shortcutParts(shortcut, isMacKeyboard()) : []
  if (parts.length === 0) return null
  // Marks the row as this action's: in a modal dialog its key presses the row.
  return <span {...{ [ACTION_KEYS_ATTRIBUTE]: action }} className={`inline-flex shrink-0 items-center gap-0.5 ${className}`}>{parts.map((part, n) => <Kbd key={n}>{part}</Kbd>)}</span>
}
