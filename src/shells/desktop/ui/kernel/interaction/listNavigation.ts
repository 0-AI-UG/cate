// The keyboard of every list in a dialog: ↑/↓ move the active row (skipping
// disabled rows), Home/End jump to the ends, Enter picks the active row and
// 1–9 pick one of nine enabled rows: the first nine in view, so scrolling
// renumbers them. The active row is kept in view. The footer's hints are generated from the
// keys this hook takes, so they cannot drift from what works: the dialog
// shows `hints` (a list drawn inside a dialog it does not render publishes
// them with `useDialogHints`).
//
// A text field inside the list keeps its keys, except one marked as part of
// the list (`fieldProps`: a name field, a palette's search), which gives up
// ↑/↓/Enter only. Other controls in the list (a crumb, a remove button)
// keep all their keys.
//
// A list with a name to type (Save As) keeps focus on the list, so its
// digits work from the start, and names that field in `typeInto`: a
// printable key, Backspace or a paste on the list moves focus there, where it
// lands, and ↑/↓ in it hand focus back to the list.

import { useEffect, useRef, useState, type HTMLAttributes, type KeyboardEvent, type RefObject } from 'react'
import type { DialogHint } from './components/Modal'
import { isTextEntry } from './textEntry'

export interface ListNavigationOptions {
  /** How many rows the list has. */
  count: number
  /** Disabled rows are skipped by every key and drawn disabled. Default: all enabled. */
  isEnabled?: (index: number) => boolean
  /** Enter, a digit or a click on row `index`. */
  onPick: (index: number) => void
  /** ↑ on the first row goes to the last (default), or stays. */
  wrap?: boolean
  /** Rows side by side (a toolbar's row of choices): ←/→ move instead of
   *  ↑/↓, and `onLeft`/`onRight` are not used. Default vertical. */
  orientation?: 'vertical' | 'horizontal'
  /** 1–9 pick nine enabled rows (from the first one in view), shown as
   *  chips (with two or more enabled rows, while no text field has focus).
   *  Default true. */
  numbered?: boolean
  /** The first active row; -1 for none until a key or the pointer picks
   *  one (a menu). Default: the first enabled one. */
  initial?: number
  /** → on the active row (open a folder, a submenu). */
  onRight?: (index: number) => void
  /** ← on the active row. */
  onLeft?: (index: number) => void
  /** What Enter does, for its hint: a word or one per active row. Default "Select". */
  pickLabel?: string | ((index: number) => string)
  /** Hints for the dialog's own further keys (→ Open, ⌘S Save). */
  extraHints?: readonly DialogHint[]
  /** The text field typing on the list goes to (see the top). */
  typeInto?: RefObject<HTMLInputElement | null>
}

export interface ListNavigation {
  active: number
  setActive: (index: number) => void
  onKeyDown: (event: KeyboardEvent<HTMLElement>) => void
  /** Spread on row `index` (a `ListRow` or a button). */
  rowProps: (index: number) => ListRowNavProps
  /** Spread on a text field that is part of the list (↑/↓/Enter go to the list). */
  fieldProps: { 'data-list-field': '' }
  hints: readonly DialogHint[]
}

export type ListRowNavProps = Pick<HTMLAttributes<HTMLElement>, 'role' | 'tabIndex' | 'onMouseMove' | 'onClick'> & {
  /** The row's element, to keep the active row in view. */
  ref: (element: HTMLElement | null) => void
  'aria-selected': boolean
  'data-active': boolean
  'data-list-row': ''
  'data-menu-item': '' | undefined
  'data-key': string | undefined
  disabled: boolean | undefined
}

const CONTROL = 'button, a[href], input, select, textarea, [contenteditable="true"], [role="button"]'

/** Focus is in a text field: digits are typed, not picked. */
function useTextFieldFocused(): boolean {
  const [focused, setFocused] = useState(() => typeof document !== 'undefined' && isTextEntry(document.activeElement))
  useEffect(() => {
    const update = (): void => setFocused(isTextEntry(document.activeElement))
    update()
    document.addEventListener('focusin', update)
    document.addEventListener('focusout', update)
    return () => {
      document.removeEventListener('focusin', update)
      document.removeEventListener('focusout', update)
    }
  }, [])
  return focused
}

/** The nearest ancestor of `element` that scrolls vertically; null when none does. */
function scrollParent(element: HTMLElement | undefined): HTMLElement | null {
  for (let node = element?.parentElement; node; node = node.parentElement) {
    const overflow = getComputedStyle(node).overflowY
    if ((overflow === 'auto' || overflow === 'scroll') && node.scrollHeight > node.clientHeight) return node
  }
  return null
}

/** What a press in a list still goes to: fields, sliders and things to drag. */
const TAKES_PRESS = 'input, textarea, select, [contenteditable="true"], [role="slider"], [draggable="true"]'

/** A list that takes focus when it is shown (a menu, a flyout), while
 *  `enabled`, and gives it back where it was when it goes: focus left in it,
 *  or lost with it, returns; focus the person moved elsewhere stays. A press
 *  on a heading, a button or a gap in the list gives the list the focus, not
 *  what was pressed, so its keys go on working; its own search field keeps it,
 *  and fields and things to drag take the press. */
export function useFocusWhileShown(ref: RefObject<HTMLElement | null>, enabled: boolean): void {
  useEffect(() => {
    const list = ref.current
    if (!enabled || !list) return
    const before = document.activeElement
    const back = before instanceof HTMLElement && !list.contains(before) ? before : null
    list.focus({ preventScroll: true })
    const onPress = (event: MouseEvent): void => {
      if ((event.target as Element).closest(TAKES_PRESS)) return
      event.preventDefault()
      const active = document.activeElement
      if (!(active && list.contains(active) && active.closest('[data-list-field]'))) list.focus({ preventScroll: true })
    }
    list.addEventListener('mousedown', onPress)
    return () => {
      list.removeEventListener('mousedown', onPress)
      const active = document.activeElement
      if (back?.isConnected && (!active || active === document.body || list.contains(active))) back.focus({ preventScroll: true })
    }
  }, [ref, enabled])
}

export function useListNavigation({
  count,
  isEnabled = () => true,
  onPick,
  wrap = true,
  orientation = 'vertical',
  numbered = true,
  initial,
  onRight,
  onLeft,
  pickLabel = 'Select',
  extraHints = [],
  typeInto,
}: ListNavigationOptions): ListNavigation {
  const enabled: number[] = []
  for (let i = 0; i < count; i++) if (isEnabled(i)) enabled.push(i)
  const [stored, setActive] = useState(() => initial ?? enabled[0] ?? 0)
  const active = count === 0 || stored < 0 ? -1 : Math.min(stored, count - 1)
  const inField = useTextFieldFocused()
  // A lone row needs no digit (Enter picks it); nor does a list while a text field takes the digits.
  const digits = numbered && !inField && enabled.length > 1 ? Math.min(9, enabled.length) : 0
  const rows = useRef(new Map<number, HTMLElement>())
  const fromPointer = useRef(false)
  // The numbered rows: `digits` enabled rows from the first one in view
  // (`first`, a position in `enabled`), measured again whenever the list scrolls.
  const [firstInView, setFirstInView] = useState(0)
  const first = Math.min(firstInView, Math.max(0, enabled.length - digits))
  const enabledKey = enabled.join(',')
  useEffect(() => {
    const measure = (): void => {
      const indices = enabledKey ? enabledKey.split(',').map(Number) : []
      const container = scrollParent(rows.current.get(indices[0]))
      if (!container) { setFirstInView(0); return }
      const top = container.getBoundingClientRect().top
      const at = indices.findIndex((index) => {
        const row = rows.current.get(index)
        return !!row && row.getBoundingClientRect().top >= top - 1
      })
      setFirstInView(Math.max(0, at))
    }
    measure()
    const onScroll = (event: Event): void => {
      if (event.target instanceof Node && [...rows.current.values()].some((row) => (event.target as Node).contains(row))) measure()
    }
    document.addEventListener('scroll', onScroll, true)
    window.addEventListener('resize', measure)
    return () => {
      document.removeEventListener('scroll', onScroll, true)
      window.removeEventListener('resize', measure)
    }
  }, [enabledKey])

  // The active row is scrolled into view (and so renumbers the rows), unless
  // the pointer made it active: it is under the pointer already.
  useEffect(() => {
    if (fromPointer.current) { fromPointer.current = false; return }
    if (active >= 0) rows.current.get(active)?.scrollIntoView?.({ block: 'nearest' })
  }, [active])

  const pick = (index: number): void => {
    if (index < 0 || index >= count || !isEnabled(index)) return
    setActive(index)
    onPick(index)
  }
  const step = (delta: 1 | -1): number => {
    // From no active row, ↓ goes to the first row and ↑ to the last.
    if (active < 0) return (delta === 1 ? enabled[0] : enabled[enabled.length - 1]) ?? -1
    for (let i = 1; i <= count; i++) {
      let next = active + delta * i
      if (wrap) next = ((next % count) + count) % count
      else if (next < 0 || next >= count) return active
      if (isEnabled(next)) return next
    }
    return active
  }

  const onKeyDown = (event: KeyboardEvent<HTMLElement>): void => {
    const root = event.currentTarget
    const target = event.target as HTMLElement
    // A portaled popover's keys bubble through React, not through this list.
    if (!root.contains(target)) return
    const field = isTextEntry(target)
    if (event.metaKey || event.ctrlKey || event.altKey) {
      if (!field && !event.altKey && !event.shiftKey && event.key.toLowerCase() === 'v') typeInto?.current?.focus({ preventScroll: true })
      return
    }
    if (field && !target.closest('[data-list-field]')) return
    if (!field) {
      const control = target.closest(CONTROL)
      if (control && control !== root && root.contains(control) && !control.closest('[data-list-row]')) return
    }
    // Shifted, only a printable key does anything: it types into the field.
    if (event.shiftKey) {
      if (!field && event.key.length === 1) typeInto?.current?.focus({ preventScroll: true })
      return
    }
    // ↑/↓ in the field to type into move the active row and hand focus back to the list.
    if (field && target === typeInto?.current && (event.key === 'ArrowDown' || event.key === 'ArrowUp') && count) {
      event.preventDefault()
      setActive(step(event.key === 'ArrowDown' ? 1 : -1))
      // The list its rows are in, else the element that takes the list's keys.
      const list = [...rows.current.values()][0]?.closest<HTMLElement>('[role="listbox"], [role="menu"]')
      ;(list ?? root).focus({ preventScroll: true })
      return
    }
    const take = (run: () => void): void => { event.preventDefault(); run() }
    const horizontal = orientation === 'horizontal'
    switch (event.key) {
      case horizontal ? 'ArrowRight' : 'ArrowDown': if (count) take(() => setActive(step(1))); return
      case horizontal ? 'ArrowLeft' : 'ArrowUp': if (count) take(() => setActive(step(-1))); return
      case 'Enter': if (active >= 0 && isEnabled(active)) take(() => pick(active)); return
    }
    if (field) return
    switch (event.key) {
      case 'Home': if (enabled.length) take(() => setActive(enabled[0])); return
      case 'End': if (enabled.length) take(() => setActive(enabled[enabled.length - 1])); return
      case 'ArrowRight': if (!horizontal && onRight && active >= 0) take(() => onRight(active)); return
      case 'ArrowLeft': if (!horizontal && onLeft && active >= 0) take(() => onLeft(active)); return
    }
    if (/^[1-9]$/.test(event.key) && Number(event.key) <= digits) { take(() => pick(enabled[first + Number(event.key) - 1])); return }
    // Any other printable key, and Backspace: focus the field first, so the key lands there.
    if (event.key.length === 1 || event.key === 'Backspace') typeInto?.current?.focus({ preventScroll: true })
  }

  const rowProps = (index: number): ListRowNavProps => {
    const on = isEnabled(index)
    const digit = on && numbered ? enabled.indexOf(index) - first + 1 : 0
    return {
      ref: (element) => { if (element) rows.current.set(index, element); else rows.current.delete(index) },
      role: 'option',
      tabIndex: -1,
      'aria-selected': index === active,
      'data-active': index === active,
      'data-list-row': '',
      // Every row of a numbered list keeps room for a digit, so its keys do not shift as the digits move.
      'data-menu-item': numbered ? '' : undefined,
      'data-key': digit > 0 && digit <= digits ? String(digit) : undefined,
      disabled: on ? undefined : true,
      onMouseMove: () => { if (on && index !== active) { fromPointer.current = true; setActive(index) } },
      onClick: () => pick(index),
    }
  }

  const label = typeof pickLabel === 'function' ? pickLabel(active) : pickLabel
  const hints: DialogHint[] = [
    ...(enabled.length > 1 ? [{ keys: orientation === 'horizontal' ? ['←', '→'] : ['↑', '↓'], label: 'Navigate' }] : []),
    ...(enabled.length > 0 ? [{ keys: ['Enter'], label }] : []),
    ...(digits > 0 ? [{ keys: [`1–${digits}`], label: 'Pick' }] : []),
    ...extraHints,
  ]

  return { active, setActive, onKeyDown, rowProps, fieldProps: { 'data-list-field': '' }, hints }
}
