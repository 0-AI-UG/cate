// The one menu: every in-app menu, select and context menu draws its rows
// with `MenuList`, so every one has the same keys without the caller setting
// any. ↑/↓ move, Home/End jump, Enter picks, → opens a submenu and ← leaves
// it, and 1–9 pick the first nine enabled rows (`useListNavigation`). A row
// that names its `action` shows that action's current key. Digits are
// drawn only while the list has focus, so a menu never shows a key that does
// nothing.
//
// `MenuButton` is a button that opens a list; `DropdownSelect` (a value
// picker) and `ContextMenuHost` (at the pointer) draw theirs with
// `MenuList` too.

import { useEffect, useId, useRef, useState, type CSSProperties, type ReactNode, type RefObject } from 'react'
import { Check, ChevronRight } from 'lucide-react'
import type { ActionId } from '@kernel/interaction/contract'
import { useListNavigation } from '../listNavigation'
import { isMacKeyboard } from '../platform'
import { useActionKeyLabel } from '../shortcuts/hooks'
import { FloatingLayer, POPOVER_SURFACE, PopoverSurface, useDismissableLayer, useViewportPopoverPosition } from './Popover'
import { ACTION_KEYS_ATTRIBUTE, useEscapeLayer } from './dialogLayers'
import { Tooltip } from './Tooltip'

export interface MenuRow {
  type?: 'item'
  id: string
  label: string
  icon?: ReactNode
  /** Set (true or false) on a checkbox or choice row. */
  checked?: boolean
  enabled?: boolean
  danger?: boolean
  /** The row's accessible name, when the label alone is not. */
  ariaLabel?: string
  /** A fixed key shown beside the label (an Electron accelerator,
   *  `CmdOrCtrl+C`). */
  accelerator?: string
  /** The action the row runs: its current key is shown, and follows edits
   *  in Settings (none while unbound). */
  action?: ActionId
  submenu?: readonly MenuEntry[]
}

/** A row, a separator, or content that takes no keys (a note, a control). */
export type MenuEntry = MenuRow | { type: 'separator' } | { type: 'custom'; key: string; node: ReactNode }

const isRow = (entry: MenuEntry): entry is MenuRow => entry.type === undefined || entry.type === 'item'

export const MENU_ROW = 'flex w-full items-center gap-2 rounded-md px-2 py-1 text-left text-[13px] text-primary disabled:opacity-40'
export const MENU_SEPARATOR = 'mx-2 my-1 border-t border-white/[0.07]'

const MAC_SYMBOLS: Record<string, string> = { cmd: '⌘', command: '⌘', cmdorctrl: '⌘', ctrl: '⌃', control: '⌃', alt: '⌥', option: '⌥', shift: '⇧', backspace: '⌫', delete: '⌦', enter: '↩', return: '↩' }
const OTHER_NAMES: Record<string, string> = { cmd: 'Ctrl', command: 'Ctrl', cmdorctrl: 'Ctrl', control: 'Ctrl', option: 'Alt', return: 'Enter' }

/** An Electron accelerator (`CmdOrCtrl+Shift+V`) as the keys draw it on
 *  this keyboard: `⌘⇧V` on a Mac, `Ctrl+Shift+V` elsewhere. */
export function acceleratorLabel(accelerator: string, mac = isMacKeyboard()): string {
  const parts = accelerator.split('+').map((part) => {
    const lower = part.toLowerCase()
    return (mac ? MAC_SYMBOLS[lower] : OTHER_NAMES[lower]) ?? (part.length === 1 ? part.toUpperCase() : part)
  })
  return parts.join(mac ? '' : '+')
}

export interface MenuListProps {
  entries: readonly MenuEntry[]
  onPick(id: string): void
  label?: string
  labelledBy?: string
  /** `listbox` for a value picker (rows are options). Default `menu`. */
  role?: 'menu' | 'listbox'
  /** Take focus when shown (default). A menu that opens on hover leaves
   *  focus where it is, and so shows no digits. */
  autoFocus?: boolean
  /** The row active when shown; default none. */
  initialId?: string
  onHighlight?(id: string | null): void
  /** ← in a submenu: back to its parent. */
  onBack?(): void
  /** Drawn above the rows inside the list's keys (a search field marked with
   *  `useListNavigation`'s `fieldProps`: ↑/↓/Enter go to the list). */
  header?: ReactNode
  /** The header's search field: focus stays on the list (its digits work)
   *  and typing goes there (`useListNavigation`'s `typeInto`). */
  typeInto?: RefObject<HTMLInputElement | null>
  /** Shown when there are no entries. */
  empty?: ReactNode
  className?: string
  /** Classes of the scrolling box around the rows. */
  rowsClassName?: string
  /** The base of the rows' ids (`<id>-<row>`), for an `aria-activedescendant`. */
  id?: string
}

export function MenuList({ entries, onPick, label, labelledBy, role = 'menu', autoFocus = true, initialId, onHighlight, onBack, header, typeInto, empty, className = '', rowsClassName = '', id: idProp }: MenuListProps): JSX.Element {
  const ref = useRef<HTMLDivElement>(null)
  const generatedId = useId()
  const id = idProp ?? generatedId
  const rows = entries.filter(isRow)
  const [sub, setSub] = useState<{ row: number; rect: DOMRect; focus: boolean } | null>(null)
  const keyLabel = useActionKeyLabel()

  const openSub = (row: number, focus: boolean): void => {
    const element = document.getElementById(`${id}-${row}`)
    if (rows[row]?.submenu?.length && element) setSub({ row, rect: element.getBoundingClientRect(), focus })
  }
  const nav = useListNavigation({
    count: rows.length,
    isEnabled: (index) => rows[index].enabled !== false,
    initial: initialId === undefined ? -1 : rows.findIndex((row) => row.id === initialId),
    onPick: (index) => rows[index].submenu?.length ? openSub(index, true) : onPick(rows[index].id),
    onRight: (index) => openSub(index, true),
    onLeft: onBack ? () => onBack() : undefined,
    typeInto,
  })

  useEffect(() => { if (autoFocus) ref.current?.focus({ preventScroll: true }) }, [autoFocus])
  // Other rows (a search narrowed them): the first one is active.
  const rowIds = rows.map((row) => row.id).join('\n')
  const shownIds = useRef(rowIds)
  useEffect(() => {
    if (rowIds === shownIds.current) return
    shownIds.current = rowIds
    nav.setActive(rows.findIndex((row) => row.enabled !== false))
  }, [rowIds]) // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    onHighlight?.(rows[nav.active]?.id ?? null)
  }, [nav.active]) // eslint-disable-line react-hooks/exhaustive-deps

  const rowRole = role === 'listbox' ? 'option' : (row: MenuRow) => row.checked === undefined ? 'menuitem' : 'menuitemcheckbox'
  let rowIndex = -1
  return (
    <>
      <div
        ref={ref}
        id={id}
        role={role}
        aria-label={label}
        aria-labelledby={labelledBy}
        aria-activedescendant={nav.active >= 0 ? `${id}-${nav.active}` : undefined}
        tabIndex={-1}
        data-menu-keys=""
        className={`outline-none ${className}`}
        onKeyDown={nav.onKeyDown}
      >
        {header}
        <div className={rowsClassName}>
          {entries.map((entry, index) => {
            if (entry.type === 'separator') return <div key={`sep-${index}`} role="separator" className={MENU_SEPARATOR} />
            if (entry.type === 'custom') return <div key={entry.key} role="none">{entry.node}</div>
            const row = ++rowIndex
            const props = nav.rowProps(row)
            const accelerator = entry.accelerator ? acceleratorLabel(entry.accelerator) : entry.action ? keyLabel(entry.action) : null
            return (
              <button
                key={entry.id}
                id={`${id}-${row}`}
                type="button"
                {...props}
                role={typeof rowRole === 'string' ? rowRole : rowRole(entry)}
                aria-checked={role === 'menu' && entry.checked !== undefined ? entry.checked : undefined}
                aria-haspopup={entry.submenu?.length ? 'menu' : undefined}
                aria-label={entry.ariaLabel}
                onMouseEnter={() => { if (entry.enabled !== false) { nav.setActive(row); if (entry.submenu?.length) openSub(row, false); else setSub(null) } }}
                className={`${MENU_ROW} ${row === nav.active ? 'bg-row-selected' : ''} ${entry.danger ? 'text-danger' : ''}`}
              >
                {entry.icon}
                <span className="min-w-0 flex-1 truncate">{entry.label}</span>
                {entry.checked && <Check size={13} className="shrink-0 text-secondary" />}
                {accelerator && <span {...(entry.action && !entry.accelerator ? { [ACTION_KEYS_ATTRIBUTE]: entry.action } : {})} className="ml-3 shrink-0 text-[12px] text-muted">{accelerator}</span>}
                {entry.submenu?.length ? <ChevronRight size={13} className="shrink-0 text-muted" /> : null}
              </button>
            )
          })}
          {entries.length === 0 && empty}
        </div>
      </div>
      {sub && rows[sub.row]?.submenu && (
        <Submenu
          key={sub.row}
          ownerId={`${id}-${sub.row}`}
          rect={sub.rect}
          entries={rows[sub.row].submenu!}
          label={rows[sub.row].label}
          focus={sub.focus}
          onPick={onPick}
          onBack={() => { setSub(null); ref.current?.focus({ preventScroll: true }) }}
        />
      )}
    </>
  )
}

/** A submenu beside its row, flipped left when it does not fit. */
/** A menu drawn before it is placed (to measure it) is invisible, not
 *  `visibility: hidden`: a hidden list cannot take focus, and a menu shows its
 *  digits and takes its keys only while focused. */
export function unplaced(pos: unknown): CSSProperties | undefined {
  return pos ? undefined : { opacity: 0, pointerEvents: 'none' }
}

function Submenu({ ownerId, rect, entries, label, focus, onPick, onBack }: {
  ownerId: string
  rect: DOMRect
  entries: readonly MenuEntry[]
  label: string
  focus: boolean
  onPick(id: string): void
  onBack(): void
}): JSX.Element {
  const ref = useRef<HTMLDivElement>(null)
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null)
  useEffect(() => {
    const box = ref.current?.getBoundingClientRect()
    if (!box) return
    const margin = 8
    let left = rect.right - 4
    if (left + box.width > innerWidth - margin) left = rect.left - box.width + 4
    const top = Math.min(rect.top - 6, innerHeight - box.height - margin)
    setPos({ left: Math.max(margin, left), top: Math.max(margin, top) })
  }, [rect])
  return (
    <FloatingLayer
      ref={ref}
      data-popover-owner={ownerId}
      data-menu-submenu=""
      className={`min-w-[200px] max-w-[320px] max-h-80 overflow-y-auto p-1 ${POPOVER_SURFACE}`}
      style={{ left: pos?.left ?? rect.right, top: pos?.top ?? rect.top, ...unplaced(pos) }}
      onMouseDown={(event) => event.stopPropagation()}
    >
      <MenuList entries={entries} label={label} autoFocus={focus} initialId={focus ? entries.find(isRow)?.id : undefined} onPick={onPick} onBack={onBack} />
    </FloatingLayer>
  )
}

/** A button that opens a menu under it. `onPick` gets the chosen row's id;
 *  the caller applies it. */
export function MenuButton({ entries, onPick, label, buttonLabel = label, className, openClassName = '', tooltip, action, disabled, width = 208, align = 'end', children }: {
  entries: readonly MenuEntry[]
  onPick: (id: string) => void
  /** Names the menu. */
  label: string
  /** Names the button: default `label`; null when its content names it. */
  buttonLabel?: string | null
  className: string
  /** Added to the button while the menu is open. */
  openClassName?: string
  /** Shown on hover while closed. */
  tooltip?: string
  /** The action that opens this menu: the tooltip shows its key. */
  action?: ActionId
  disabled?: boolean
  width?: number
  /** Which edge of the button the menu lines up with. */
  align?: 'start' | 'end'
  /** The button's content, or a function of whether the menu is open. */
  children: ReactNode | ((open: boolean) => ReactNode)
}): JSX.Element {
  const [open, setOpen] = useState(false)
  const trigger = useRef<HTMLButtonElement>(null)
  const popover = useRef<HTMLDivElement>(null)
  const id = useId()
  const { pos, portalTarget } = useViewportPopoverPosition(trigger, open, (rect, scale) => ({
    left: Math.max(8, Math.min(align === 'end' ? rect.right - width * scale : rect.left, window.innerWidth - width * scale - 8)),
    gap: 4,
    height: entries.length * 28 + 8,
  }), popover)
  useDismissableLayer({ open, contentRef: popover, triggerRefs: [trigger], onDismiss: () => setOpen(false), closeOnEscape: false })
  useEscapeLayer(() => { setOpen(false); trigger.current?.focus() }, open)
  const choose = (itemId: string): void => { setOpen(false); trigger.current?.focus(); onPick(itemId) }
  return <>
    <Tooltip label={tooltip} action={action} suppressed={open || !(tooltip || action)}>
      <button ref={trigger} id={`${id}-trigger`} type="button" aria-label={buttonLabel ?? undefined} disabled={disabled}
        aria-haspopup="menu" aria-expanded={open} data-popup-open={open ? '' : undefined}
        className={`${className} ${open ? openClassName : ''}`}
        onClick={() => setOpen((value) => !value)}>
        {typeof children === 'function' ? children(open) : children}
      </button>
    </Tooltip>
    {open && <PopoverSurface popoverRef={popover} pos={pos} portalTarget={portalTarget} ownerId={`${id}-trigger`} width={width} className="p-1">
      <div onKeyDown={(event) => { if (event.key === 'Tab') setOpen(false) }}>
        <MenuList entries={entries} label={label} onPick={choose} />
      </div>
    </PopoverSurface>}
  </>
}
