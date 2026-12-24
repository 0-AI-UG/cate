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

import { useEffect, useId, useRef, useState, type CSSProperties, type MouseEvent, type ReactNode, type RefObject } from 'react'
import { Check, ChevronRight, GripVertical } from 'lucide-react'
import type { ActionId, MenuAnchor } from '@kernel/interaction/contract'
import { useFocusWhileShown, useListNavigation } from '../listNavigation'
import { isMacKeyboard } from '../platform'
import { isTextEntry, isTextEntryFocused } from '../textEntry'
import { useActionKeyLabel } from '../shortcuts/hooks'
import { MoreButton } from './MoreButton'
import { FloatingLayer, POPOVER_SURFACE } from './Popover'
import { SwitchTrack } from './Switch'
import { ACTION_KEYS_ATTRIBUTE } from './dialogLayers'

export interface MenuRow {
  type?: 'item'
  id: string
  label: string
  icon?: ReactNode
  /** Set (true or false) on a checkbox or choice row. */
  checked?: boolean
  /** Set (true or false) on a row that is a switch: it draws one, and picking
   *  the row (its digit, Enter, a click) is flipping it. The caller flips it
   *  in `onPick` and leaves its menu open. */
  switched?: boolean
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
  /** The row turns into a view of its own (`ActionBarMenu`): picking it does,
   *  and →. */
  opensView?: boolean
  /** The row can be dragged out of the menu: it is drawn so (`DragGrip`) and a
   *  press on it starts the drag. */
  onDrag?(event: MouseEvent): void
  /** The row's own menu, on a right click (at the pointer). An `expanded` row
   *  also has a "⋯" for it (then under `anchor`). */
  onMenu?(anchor?: MenuAnchor): void
  /** Set on a row that opens and closes the rows under it: picking it does,
   *  and → and ←. The caller leaves those rows out while it is closed. */
  expanded?: boolean
}

/** A row, a separator, or content that takes no keys (a note, a control). */
export type MenuEntry = MenuRow | { type: 'separator' } | { type: 'custom'; key: string; node: ReactNode }

const isRow = (entry: MenuEntry): entry is MenuRow => entry.type === undefined || entry.type === 'item'

export const MENU_ROW = 'flex w-full items-center gap-2 rounded-md px-2 py-1 text-left text-[13px] text-primary disabled:opacity-40'
/** The small heading over a group of rows. */
export const MENU_HEADING = 'px-2 pt-1.5 pb-0.5 text-[11px] font-semibold text-muted select-none'
export const MENU_SEPARATOR = 'mx-2 my-1 border-t border-white/[0.07]'

/** What marks a menu row that can be dragged onto the canvas: its cursor and,
 *  before its label, the grip. */
export const DRAGGABLE_ROW = 'group/drag cursor-grab active:cursor-grabbing'
export function DragGrip(): JSX.Element {
  return <GripVertical size={12} aria-hidden data-drag-grip="" className="-mx-1 shrink-0 text-muted opacity-50 group-hover/drag:opacity-100" />
}

/** Which groups of a list the person opened or closed, against what they start
 *  as. */
export function useToggledGroups(openAtFirst: boolean): { isOpen(key: string): boolean; toggle(key: string): void } {
  const [toggled, setToggled] = useState<ReadonlySet<string>>(new Set())
  return {
    isOpen: (key) => toggled.has(key) !== openAtFirst,
    toggle: (key) => setToggled((current) => {
      const next = new Set(current)
      if (!next.delete(key)) next.add(key)
      return next
    }),
  }
}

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
  /** Take focus when shown (default), and give it back where it was when
   *  the menu closes. */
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
  /** Last rows, drawn under the scrolling box so they stay in view (Back). */
  tail?: readonly MenuEntry[]
  /** Shown when there are no entries. */
  empty?: ReactNode
  className?: string
  /** Classes of the scrolling box around the rows. */
  rowsClassName?: string
  /** The base of the rows' ids (`<id>-<row>`), for an `aria-activedescendant`. */
  id?: string
}

/** Someone is typing in an open submenu: the pointer crossing its parent does
 *  not take it away. */
function typingInSubmenu(): boolean {
  return isTextEntry(document.activeElement) && !!document.activeElement?.closest('[data-menu-submenu]')
}

export function MenuList({ entries, onPick, label, labelledBy, role = 'menu', autoFocus = true, initialId, onHighlight, onBack, header, typeInto, tail = [], empty, className = '', rowsClassName = '', id: idProp }: MenuListProps): JSX.Element {
  const ref = useRef<HTMLDivElement>(null)
  const generatedId = useId()
  const id = idProp ?? generatedId
  const rows = [...entries, ...tail].filter(isRow)
  const [sub, setSub] = useState<OpenSubmenu | null>(null)
  const keyLabel = useActionKeyLabel()

  // An open submenu has the keys, so it shows its digits. Hovering a row does
  // not take them from a field someone is typing in.
  const openSub = (row: number, by: 'pick' | 'hover'): void => {
    const element = document.getElementById(`${id}-${row}`)
    if (rows[row]?.submenu?.length && element) setSub({ row, rect: element.getBoundingClientRect(), focus: by === 'pick' || !isTextEntryFocused(), first: by === 'pick' })
  }
  // Opening or closing a row keeps it active, though the rows under it change.
  const toggled = useRef(false)
  const pick = (index: number): void => {
    if (rows[index].submenu?.length) { openSub(index, 'pick'); return }
    toggled.current = rows[index].expanded !== undefined
    onPick(rows[index].id)
  }
  const nav = useListNavigation({
    count: rows.length,
    isEnabled: (index) => rows[index].enabled !== false,
    initial: initialId === undefined ? -1 : rows.findIndex((row) => row.id === initialId),
    onPick: pick,
    onRight: (index) => rows[index].expanded === false || rows[index].opensView ? pick(index) : openSub(index, 'pick'),
    onLeft: (index) => rows[index]?.expanded ? pick(index) : onBack?.(),
    typeInto,
  })

  useFocusWhileShown(ref, autoFocus)
  // Other rows (a search narrowed them): the first one is active, past the
  // open rows over it.
  const rowIds = rows.map((row) => row.id).join('\n')
  const shownIds = useRef(rowIds)
  useEffect(() => {
    if (rowIds === shownIds.current) return
    shownIds.current = rowIds
    if (!toggled.current) nav.setActive(rows.findIndex((row) => row.enabled !== false && !row.expanded))
  }, [rowIds]) // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { toggled.current = false })
  useEffect(() => {
    onHighlight?.(rows[nav.active]?.id ?? null)
  }, [nav.active]) // eslint-disable-line react-hooks/exhaustive-deps

  const checkedOf = (row: MenuRow): boolean | undefined => row.switched ?? row.checked
  const rowRole = role === 'listbox' ? 'option' : (row: MenuRow) => checkedOf(row) === undefined ? 'menuitem' : 'menuitemcheckbox'
  let rowIndex = -1
  const renderEntry = (entry: MenuEntry, index: number): JSX.Element => {
    if (entry.type === 'separator') return <div key={`sep-${index}`} role="separator" className={MENU_SEPARATOR} />
    if (entry.type === 'custom') return <div key={entry.key} role="none">{entry.node}</div>
    const row = ++rowIndex
    const props = nav.rowProps(row)
    const accelerator = entry.accelerator ? acceleratorLabel(entry.accelerator) : entry.action ? keyLabel(entry.action) : null
    const more = entry.expanded !== undefined && entry.onMenu
    const button = (
      <button
        key={entry.id}
        id={`${id}-${row}`}
        type="button"
        {...props}
        role={typeof rowRole === 'string' ? rowRole : rowRole(entry)}
        aria-checked={role === 'menu' ? checkedOf(entry) : undefined}
        aria-haspopup={entry.submenu?.length ? 'menu' : undefined}
        aria-expanded={entry.opensView ? false : entry.expanded}
        data-menu-view={entry.opensView ? entry.id : undefined}
        aria-label={entry.ariaLabel}
        onMouseEnter={() => { if (entry.enabled !== false && !typingInSubmenu()) { nav.setActive(row); if (entry.submenu?.length) openSub(row, 'hover'); else setSub(null) } }}
        onMouseDown={entry.onDrag}
        onContextMenu={entry.onMenu && ((event) => { event.preventDefault(); entry.onMenu!() })}
        className={`${MENU_ROW} ${entry.onDrag ? DRAGGABLE_ROW : ''} ${row === nav.active ? 'bg-row-selected' : ''} ${entry.danger ? 'text-danger' : ''}`}
      >
        {entry.onDrag && <DragGrip />}
        {entry.expanded !== undefined && <ChevronRight size={12} aria-hidden className={`shrink-0 text-muted transition-transform ${entry.expanded ? 'rotate-90' : ''}`} />}
        {entry.icon}
        <span className="min-w-0 flex-1 truncate">{entry.label}</span>
        {entry.checked && <Check size={13} className="shrink-0 text-secondary" />}
        {accelerator && <span {...(entry.action && !entry.accelerator ? { [ACTION_KEYS_ATTRIBUTE]: entry.action } : {})} className={`ml-3 shrink-0 text-[12px] text-muted ${more ? 'group-hover/more:opacity-0 group-focus-within/more:opacity-0' : ''}`}>{accelerator}</span>}
        {entry.submenu?.length || entry.opensView ? <ChevronRight size={13} className="shrink-0 text-muted" /> : null}
        {entry.switched !== undefined && <SwitchTrack on={entry.switched} small />}
      </button>
    )
    if (!more) return button
    // Beside the row, not in it, so it keeps its own keys: drawn over the
    // accelerator, before the digit.
    return (
      <div key={entry.id} role="none" className="group/more relative">
        {button}
        <MoreButton
          label={`${entry.label} actions`}
          onOpen={more}
          className="absolute right-[30px] top-1/2 inline-flex h-5 w-5 -translate-y-1/2 items-center justify-center rounded-md text-secondary opacity-0 hover:bg-hover hover:text-primary focus-visible:opacity-100 group-hover/more:opacity-100"
        />
      </div>
    )
  }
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
        onKeyDown={(event) => {
          nav.onKeyDown(event)
          // A field that let go of focus (Enter) leaves the keys to the menu.
          if (document.activeElement === document.body) ref.current?.focus({ preventScroll: true })
        }}
      >
        {header}
        <div className={rowsClassName}>
          {entries.map(renderEntry)}
          {entries.length === 0 && empty}
        </div>
        {tail.map(renderEntry)}
      </div>
      {sub && rows[sub.row]?.submenu && (
        <Submenu
          key={sub.row}
          ownerId={`${id}-${sub.row}`}
          opened={sub}
          entries={rows[sub.row].submenu!}
          label={rows[sub.row].label}
          onPick={onPick}
          onBack={() => { setSub(null); ref.current?.focus({ preventScroll: true }) }}
        />
      )}
    </>
  )
}

/** A menu drawn before it is placed (to measure it) is invisible, not
 *  `visibility: hidden`: a hidden list cannot take focus, and a menu shows its
 *  digits and takes its keys only while focused. */
export function unplaced(pos: unknown): CSSProperties | undefined {
  return pos ? undefined : { opacity: 0, pointerEvents: 'none' }
}

interface OpenSubmenu {
  row: number
  rect: DOMRect
  /** It takes the keys. */
  focus: boolean
  /** Its first row is active. */
  first: boolean
}

/** A submenu beside its row, flipped left when it does not fit. */
function Submenu({ ownerId, opened, entries, label, onPick, onBack }: {
  ownerId: string
  opened: OpenSubmenu
  entries: readonly MenuEntry[]
  label: string
  onPick(id: string): void
  onBack(): void
}): JSX.Element {
  const { rect, focus, first } = opened
  const ref = useRef<HTMLDivElement>(null)
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null)
  // Its row pressed again: the press gave the parent the focus.
  useEffect(() => {
    if (opened.focus) ref.current?.querySelector<HTMLElement>('[data-menu-keys]')?.focus({ preventScroll: true })
  }, [opened])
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
      <MenuList entries={entries} label={label} autoFocus={focus} initialId={first ? entries.find(isRow)?.id : undefined} onPick={onPick} onBack={onBack} />
    </FloatingLayer>
  )
}

