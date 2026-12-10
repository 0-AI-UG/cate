// Key bindings: the stored shape, key normalisation, display and matching.
// Which actions exist and their default keys are declared by the modules
// that own them (contract/actions.ts).

export interface StoredShortcut {
  key: string
  command: boolean
  shift: boolean
  option: boolean
  control: boolean
}

/** Build a StoredShortcut with defaults matching the Swift initializer. */
export function storedShortcut(
  key: string,
  mods: { command?: boolean; shift?: boolean; option?: boolean; control?: boolean } = {},
): StoredShortcut {
  return {
    key,
    command: mods.command ?? false,
    shift: mods.shift ?? false,
    option: mods.option ?? false,
    control: mods.control ?? false,
  }
}

/** Convert DOM KeyboardEvent key names to Cate's persisted shortcut keys. */
export function normaliseShortcutKey(key: string): string {
  switch (key) {
    case 'Tab': return '\t'
    case 'Enter': return '\r'
    case ' ': return ' '
    case 'Backspace': return 'Backspace'
    case 'Escape': return 'Escape'
    case 'ArrowLeft': return '\u2190'
    case 'ArrowRight': return '\u2192'
    case 'ArrowDown': return '\u2193'
    case 'ArrowUp': return '\u2191'
    default: return key.toLowerCase()
  }
}

const MAC_KEYS: Record<string, string> = { '\t': 'TAB', '\r': '\u21A9', ' ': 'SPACE', Backspace: '\u232B', Escape: 'Esc' }
const OTHER_KEYS: Record<string, string> = { Escape: 'Esc', '\t': 'Tab', '\r': 'Enter', ' ': 'Space', '\u2191': 'Up', '\u2193': 'Down', '\u2190': 'Left', '\u2192': 'Right' }

/** A binding as the keys draw it on the keyboard in front of the person:
 *  `⇧⌘K` on a Mac keyboard, `Ctrl+Shift+K` elsewhere (where `command` and
 *  `control` both mean Ctrl, see `platformShortcut`). Every key shown in
 *  the UI is formatted here. */
export function displayString(s: StoredShortcut, mac: boolean): string {
  // An empty key means the binding is disabled (see clearShortcut).
  if (!s.key) return 'None'
  return shortcutParts(s, mac).join(mac ? '' : '+')
}

/** The keys of a binding, one per key cap: `['⇧', '⌘', 'K']` on a Mac
 *  keyboard, `['Ctrl', 'Shift', 'K']` elsewhere. Empty for a disabled one. */
export function shortcutParts(s: StoredShortcut, mac: boolean): string[] {
  if (!s.key) return []
  const parts: string[] = []
  if (!mac) {
    if (s.command || s.control) parts.push('Ctrl')
    if (s.option) parts.push('Alt')
    if (s.shift) parts.push('Shift')
    parts.push(OTHER_KEYS[s.key] ?? (s.key.length === 1 ? s.key.toUpperCase() : s.key))
    return parts
  }
  if (s.control) parts.push('\u2303') // ⌃
  if (s.option) parts.push('\u2325')  // ⌥
  if (s.shift) parts.push('\u21E7')   // ⇧
  if (s.command) parts.push('\u2318') // ⌘
  parts.push(MAC_KEYS[s.key] ?? s.key.toUpperCase())
  return parts
}

export function sameShortcut(a: StoredShortcut, b: StoredShortcut): boolean {
  return a.key === b.key &&
    a.command === b.command &&
    a.shift === b.shift &&
    a.option === b.option &&
    a.control === b.control
}

/** A hand-edited stored shortcut, or null when malformed. */
export function parseStoredShortcut(value: unknown): StoredShortcut | null {
  if (typeof value !== 'object' || value === null) return null
  const candidate = value as Record<string, unknown>
  if (typeof candidate.key !== 'string') return null
  return storedShortcut(candidate.key, {
    command: candidate.command === true,
    shift: candidate.shift === true,
    option: candidate.option === true,
    control: candidate.control === true,
  })
}

/** The key fields of a DOM KeyboardEvent, so matching stays pure. */
export interface ShortcutKeyEvent {
  key: string
  /** The physical key (`KeyA`, `Digit1`), when known. */
  code?: string
  metaKey: boolean
  shiftKey: boolean
  altKey: boolean
  ctrlKey: boolean
}

/** A binding as it applies on this keyboard. On a Mac keyboard `command` is
 *  Cmd and `control` Ctrl. Elsewhere Ctrl is the primary modifier: both mean
 *  Ctrl (what the native menu's `CmdOrCtrl` and `Ctrl` do there). */
export function platformShortcut(s: StoredShortcut, mac: boolean): StoredShortcut {
  return mac || !s.control ? s : { ...s, command: true, control: false }
}

/** The key a press names: a letter or digit from the physical key when
 *  Option or Shift turned it into another character (`ß`, `!`), else the
 *  normalised `key`. */
function eventKey(event: ShortcutKeyEvent): string {
  const key = normaliseShortcutKey(event.key)
  if (/^[a-z0-9]$/.test(key)) return key
  const physical = /^(?:Key([A-Z])|Digit([0-9]))$/.exec(event.code ?? '')
  return physical ? (physical[1] ?? physical[2]).toLowerCase() : key
}

/** A key press as a stored shortcut on this keyboard (`platformShortcut`
 *  form): Ctrl is `command` off a Mac. Null for a press no binding can name
 *  (the Windows/Super key off a Mac). */
export function eventShortcut(event: ShortcutKeyEvent, mac: boolean): StoredShortcut | null {
  if (!mac && event.metaKey) return null
  return storedShortcut(eventKey(event), {
    command: mac ? event.metaKey : event.ctrlKey,
    shift: event.shiftKey,
    option: event.altKey,
    control: mac && event.ctrlKey,
  })
}

/** The key press triggers this binding on this keyboard. A disabled binding
 *  (empty key) never matches. */
export function shortcutMatches(event: ShortcutKeyEvent, stored: StoredShortcut, mac: boolean): boolean {
  if (!stored.key) return false
  const pressed = eventShortcut(event, mac)
  return !!pressed && sameShortcut(pressed, platformShortcut(stored, mac))
}
