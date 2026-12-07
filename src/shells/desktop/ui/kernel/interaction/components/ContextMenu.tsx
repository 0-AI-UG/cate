// The menu any code opens with a list of items: drawn in the app with
// `MenuList` (Menu.tsx), the rows and keys of every other menu, at the
// pointer (a right click) or under the control it belongs to (`anchor`: a
// "⋯" or another button). `showContextMenu(items)` resolves with the picked
// id, or null when dismissed. `ContextMenuHost` is mounted once per window
// and draws whichever menu is open.

import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { ContextMenuItem, ContextMenuOptions, MenuAnchor } from '@kernel/interaction/contract'
import { MenuList, unplaced, type MenuEntry } from './Menu'
import { POPOVER_SURFACE } from './Popover'
import { popoverLayer, useEscapeLayer } from './dialogLayers'
import { ownLayer } from './layerOwnership'

interface Open { seq: number; items: ContextMenuItem[]; x: number; y: number; anchor?: MenuAnchor; origin: Element | null; onHighlight?(id: string | null): void; resolve(id: string | null): void }

let current: Open | null = null
let seq = 0
let pointer = { x: 24, y: 24 }
const listeners = new Set<() => void>()
const notify = () => { for (const l of [...listeners]) l() }

const sameAnchor = (a: MenuAnchor | undefined, b: MenuAnchor | undefined): boolean =>
  !!a && !!b && a.left === b.left && a.top === b.top && a.right === b.right && a.bottom === b.bottom
const inAnchor = (anchor: MenuAnchor | undefined, x: number, y: number): boolean =>
  !!anchor && x >= anchor.left && x <= anchor.right && y >= anchor.top && y <= anchor.bottom
const inMenu = (element: Element | null): boolean => !!element?.closest?.('[data-context-menu], [data-menu-submenu]')
/** What the menu was opened from: the control under its anchor, else what is
 *  under the pointer. A popover holding it treats the menu as its own. */
function originOf(x: number, y: number, anchor: MenuAnchor | undefined): Element | null {
  if (typeof document.elementFromPoint !== 'function') return null
  return anchor
    ? document.elementFromPoint((anchor.left + anchor.right) / 2, (anchor.top + anchor.bottom) / 2)
    : document.elementFromPoint(x, y)
}

/** Opens a menu at the pointer, or under `options.anchor`. Opening another
 *  dismisses this one; opening one at the open menu's anchor only closes it
 *  (its button toggles). Focus goes back where it was when the menu closes. */
export function showContextMenu(items: ContextMenuItem[], options: ContextMenuOptions = {}): Promise<string | null> {
  const toggled = !!current && sameAnchor(current.anchor, options.anchor)
  current?.resolve(null)
  if (toggled) return Promise.resolve(null)
  const returnFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null
  return new Promise((resolve) => {
    const entry: Open = {
      seq: ++seq,
      items,
      x: pointer.x,
      y: pointer.y,
      anchor: options.anchor,
      origin: originOf(pointer.x, pointer.y, options.anchor),
      onHighlight: options.onHighlight,
      resolve: (id) => {
        if (current !== entry) return
        current = null
        options.onHighlight?.(null)
        if (returnFocus?.isConnected && (inMenu(document.activeElement) || document.activeElement === document.body)) returnFocus.focus({ preventScroll: true })
        notify()
        resolve(id)
      },
    }
    current = entry
    notify()
  })
}

/** A row with no id is drawn but picks nothing. */
const NO_ID = '\u0000'

/** The contract's items as menu entries. */
function menuEntries(items: readonly ContextMenuItem[]): MenuEntry[] {
  return items.map((item, index) => item.type === 'separator'
    ? { type: 'separator' as const }
    : {
        id: item.id ?? `${NO_ID}${index}`,
        label: item.label ?? '',
        accelerator: item.accelerator,
        action: item.action,
        enabled: item.enabled !== false,
        checked: item.type === 'checkbox' ? item.checked === true : undefined,
        submenu: item.submenu ? menuEntries(item.submenu) : undefined,
      })
}

/** Where a menu of `size` goes: under its anchor's left edge (above when it
 *  does not fit below), else at the pointer; always inside the window. */
export function menuPosition(open: Pick<Open, 'x' | 'y' | 'anchor'>, size: { width: number; height: number }): { left: number; top: number } {
  const margin = 8
  const gap = 4
  const fitLeft = (left: number) => Math.max(margin, Math.min(left, innerWidth - size.width - margin))
  const fitTop = (top: number) => Math.max(margin, Math.min(top, innerHeight - size.height - margin))
  const { anchor } = open
  if (!anchor) return { left: fitLeft(open.x), top: fitTop(open.y) }
  const below = anchor.bottom + gap
  const above = anchor.top - gap - size.height
  return { left: fitLeft(anchor.left), top: fitTop(below + size.height <= innerHeight - margin || above < margin ? below : above) }
}

/** The open menu, kept inside the window. */
function PointMenu({ open }: { open: Open }): JSX.Element {
  const ref = useRef<HTMLDivElement>(null)
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null)
  useLayoutEffect(() => {
    const box = ref.current?.getBoundingClientRect()
    if (box) setPos(menuPosition(open, box))
  }, [open])
  useLayoutEffect(() => (ref.current && open.origin ? ownLayer(ref.current, open.origin) : undefined), [open])
  return (
    <div
      ref={ref}
      data-context-menu
      className={`fixed min-w-[200px] max-w-[320px] p-1 ${POPOVER_SURFACE}`}
      style={{ left: pos?.left ?? open.x, top: pos?.top ?? open.y, zIndex: popoverLayer(), ...unplaced(pos) }}
      onMouseDown={(event) => event.stopPropagation()}
      onContextMenu={(event) => event.preventDefault()}
    >
      <MenuList entries={menuEntries(open.items)} onPick={(id) => { if (!id.startsWith(NO_ID)) open.resolve(id) }} onHighlight={open.onHighlight} />
    </div>
  )
}

export function ContextMenuHost(): JSX.Element | null {
  const [, force] = useState(0)
  useEffect(() => {
    const update = () => force((n) => n + 1)
    listeners.add(update)
    return () => { listeners.delete(update) }
  }, [])
  useEffect(() => {
    // Where the menu opens: the last place the pointer pressed.
    const track = (event: MouseEvent) => { pointer = { x: event.clientX, y: event.clientY } }
    document.addEventListener('contextmenu', track, true)
    document.addEventListener('mousedown', track, true)
    return () => {
      document.removeEventListener('contextmenu', track, true)
      document.removeEventListener('mousedown', track, true)
    }
  }, [])
  const open = current
  // Escape closes the menu before any dialog under it.
  useEscapeLayer(() => open?.resolve(null), !!open)
  useEffect(() => {
    if (!open) return
    const dismiss = () => open.resolve(null)
    const onDown = (event: MouseEvent) => {
      if (inMenu(event.target as Element | null)) return
      // A press on the menu's own button: its click toggles the menu closed.
      if (inAnchor(open.anchor, event.clientX, event.clientY)) return
      dismiss()
    }
    document.addEventListener('mousedown', onDown, true)
    window.addEventListener('blur', dismiss)
    window.addEventListener('resize', dismiss)
    return () => {
      document.removeEventListener('mousedown', onDown, true)
      window.removeEventListener('blur', dismiss)
      window.removeEventListener('resize', dismiss)
    }
  }, [open])
  if (!open) return null
  return <PointMenu key={open.seq} open={open} />
}
