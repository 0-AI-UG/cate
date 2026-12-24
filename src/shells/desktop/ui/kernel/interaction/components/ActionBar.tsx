// A bar of buttons whose popups belong to it: the one way a toolbar's button
// opens something. `ActionBar` is the card. It holds which popup is open, so
// there is one at most: opening another, by click, key or resting on its
// button, closes the first, pinned or not.
//
// A button uses `useActionBarFlyout`: it spreads `trigger` on the box around
// the button and gives the rest to `ActionBarFlyout`, which draws the popup. Out
// of a horizontal bar it slides up from behind the top edge, as part of the
// bar; beside a vertical bar, docked at the right, it floats to the left of its
// button.
//
// Every popup behaves the same. Resting on the button opens it, leaving both
// closes it, unless it is pinned or a field in it has the focus. A press
// outside or Escape closes it. Dragging something out of it closes it, to show
// where that can land.
//
// A popup of rows is an `ActionBarMenu` (its own file). A row of it may open a
// view: which one shows is the popup's `view`, and opening the popup anew, or
// resting on its button again, goes back to the rows.

import React, { createContext, useCallback, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type HTMLAttributes, type MouseEvent, type ReactNode, type RefObject } from 'react'
import { isTextEntry } from '../textEntry'
import { useHoverIntent } from './HoverIntent'
import { FloatingLayer, POPOVER_SURFACE, anchorScale, useDismissableLayer } from './Popover'

interface Bar {
  vertical: boolean
  card: RefObject<HTMLDivElement>
  /** The popup that is open. */
  openId: string | null
  open(id: string): void
  /** Closes that popup, if it is the open one. */
  close(id: string): void
}

const BarContext = createContext<Bar | null>(null)

function useBar(): Bar {
  const bar = useContext(BarContext)
  if (!bar) throw new Error('An action bar popup needs an ActionBar around it')
  return bar
}

export function ActionBar({ vertical = false, cardRef, onOpenChange, className = '', ...rest }: HTMLAttributes<HTMLDivElement> & {
  vertical?: boolean
  cardRef?: RefObject<HTMLDivElement>
  /** Whether one of its popups is open. */
  onOpenChange?: (open: boolean) => void
}): JSX.Element {
  const own = useRef<HTMLDivElement>(null)
  const card = cardRef ?? own
  const [openId, setOpenId] = useState<string | null>(null)
  const close = useCallback((id: string) => setOpenId((current) => (current === id ? null : current)), [])
  const bar = useMemo<Bar>(() => ({ vertical, card, openId, open: setOpenId, close }), [vertical, card, openId, close])
  const told = useRef(onOpenChange)
  told.current = onOpenChange
  const anyOpen = openId !== null
  useEffect(() => { told.current?.(anyOpen) }, [anyOpen])
  return (
    <BarContext.Provider value={bar}>
      <div ref={card} data-toolbar-card className={`rounded-xl bg-surface-1 bar-outline ${className}`} {...rest} />
    </BarContext.Provider>
  )
}

export interface ActionBarFlyoutState {
  open: boolean
  /** The bar is vertical: the popup floats beside it. */
  vertical: boolean
  show(): void
  close(): void
  /** The view its `ActionBarMenu` shows in place of a row; null shows the rows. */
  view: string | null
  /** Opens the popup, when it is closed, at that view. */
  showView(id: string | null): void
  /** Pinned, it stays when the pointer leaves it. It is unpinned as it closes. */
  pin(on: boolean): void
  /** Held, nothing but `close` or another popup closes it (work in it runs). */
  hold(on: boolean): void
  /** For the box around the button. */
  trigger: { ref: RefObject<HTMLDivElement>; onMouseEnter(event: MouseEvent): void; onMouseLeave(event: MouseEvent): void }
  /** For `ActionBarFlyout`. */
  surface: { id: string; ref: RefObject<HTMLDivElement>; onMouseEnter(event: MouseEvent): void; onMouseLeave(event: MouseEvent): void; onMouseDown(event: MouseEvent): void }
}

/** The popup of one button of the bar. Not `enabled`, it does not open. */
export function useActionBarFlyout({ enabled = true }: { enabled?: boolean } = {}): ActionBarFlyoutState {
  const bar = useBar()
  const id = useId()
  const open = enabled && bar.openId === id
  const trigger = useRef<HTMLDivElement>(null)
  const content = useRef<HTMLDivElement>(null)
  const pinned = useRef(false)
  const held = useRef(false)
  const [view, setView] = useState<string | null>(null)
  /** The press under way began in a field: it selects text, it drags nothing. */
  const selecting = useRef(false)
  const { open: openInBar, close: closeInBar } = bar

  const hover = useHoverIntent({
    enabled,
    open: () => { if (!pinned.current) setView(null); openInBar(id) },
    close: () => {
      const focused = document.activeElement
      if (pinned.current || held.current || (content.current?.contains(focused) && isTextEntry(focused))) return
      closeInBar(id)
    },
  })
  const { enter, leave, cancel } = hover
  const showView = useCallback((next: string | null) => { cancel(); setView(next); openInBar(id) }, [cancel, openInBar, id])
  const show = useCallback(() => showView(pinned.current ? view : null), [showView, view])
  const close = useCallback(() => { cancel(); closeInBar(id) }, [cancel, closeInBar, id])
  const pin = useCallback((on: boolean) => { pinned.current = on }, [])
  const hold = useCallback((on: boolean) => { held.current = on }, [])

  useEffect(() => { if (!open) pinned.current = held.current = false }, [open])
  useEffect(() => { if (!enabled) closeInBar(id) }, [enabled, closeInBar, id])
  useEffect(() => () => closeInBar(id), [closeInBar, id])
  useDismissableLayer({ open, contentRef: content, triggerRefs: [trigger], onDismiss: () => { if (!held.current) close() } })

  return {
    open,
    vertical: bar.vertical,
    show,
    close,
    view,
    showView,
    pin,
    hold,
    trigger: { ref: trigger, onMouseEnter: enter, onMouseLeave: leave },
    surface: {
      id,
      ref: content,
      onMouseEnter: cancel,
      onMouseLeave: (event) => {
        if (event.buttons & 1 && !selecting.current) close()
        // Onto its button: drawn inside the button's box, no enter tells of it.
        else if (event.relatedTarget instanceof Node && trigger.current?.contains(event.relatedTarget)) enter(event)
        else leave(event)
      },
      onMouseDown: (event) => { event.stopPropagation(); selecting.current = isTextEntry(event.target as Element) },
    },
  }
}

/** Length of the slide (kept in step with `.cate-slide-*` in globals.css). */
const SLIDE_MS = 200

/** How far the card is inset from each side of its bar, so the bar reads as in front. */
const INSET = 12

/** Between a vertical bar's button and its popup. */
const GAP = 10

const SCROLL = 'no-scrollbar overflow-y-auto overscroll-contain'

interface Box { bottom: number; scale?: number; left?: number; right?: number; width?: number }

export function ActionBarFlyout({ flyout, width, bare = false, children }: {
  flyout: ActionBarFlyoutState
  /** Its width beside a vertical bar; out of a horizontal one it is as wide as
   *  the bar. Default as wide as its content. */
  width?: number
  /** Beside a vertical bar its content draws its own surface. */
  bare?: boolean
  children: ReactNode
}): JSX.Element | null {
  const { open, surface, trigger } = flyout
  const { vertical, card, openId } = useBar()
  const [mounted, setMounted] = useState(open)
  const [box, setBox] = useState<Box | null>(null)

  // Stay mounted while the card slides back behind the bar.
  useEffect(() => {
    if (open) { setMounted(true); return }
    const timer = setTimeout(() => setMounted(false), SLIDE_MS)
    return () => clearTimeout(timer)
  }, [open])

  useLayoutEffect(() => {
    if (!open || !card.current) return
    const b = card.current.getBoundingClientRect()
    // On a zoomed canvas the bar is drawn smaller than its layout size; the popup follows.
    const scale = anchorScale(card.current, b)
    const s = scale ?? 1
    if (!vertical) {
      setBox({ left: b.left + INSET * s, bottom: window.innerHeight - b.top, width: b.width / s - 2 * INSET, scale })
      return
    }
    const button = trigger.ref.current?.getBoundingClientRect() ?? b
    setBox({ right: window.innerWidth - button.left, bottom: window.innerHeight - button.bottom, scale })
  }, [open, vertical, card, trigger.ref])

  // Another popup took its place: it goes at once, they never overlap.
  const replaced = openId !== null && openId !== surface.id
  if (!mounted || !box || replaced || (vertical && !open)) return null
  const { id: _id, ...layer } = surface
  const { scale, ...place } = box
  const transform = scale ? `scale(${scale})` : undefined
  if (vertical) {
    return (
      <FloatingLayer {...layer} zIndex={1000} style={{ ...place, paddingRight: GAP, transform, transformOrigin: 'bottom right' }}>
        {bare ? children : (
          <div className={`cate-spawn-flyout ${SCROLL} ${POPOVER_SURFACE}`} style={{ width, maxHeight: `min(520px, calc(100dvh - ${box.bottom + 12}px))`, transformOrigin: 'bottom right' }}>
            {children}
          </div>
        )}
      </FloatingLayer>
    )
  }
  return (
    <FloatingLayer
      {...layer}
      zIndex={1000}
      style={{
        ...place,
        // Clips only the bottom, so the shadow above and beside still shows. It
        // stops 1px short of the bar so the bar's own top outline stays visible.
        clipPath: 'inset(-32px -32px 1px -32px)',
        pointerEvents: open ? undefined : 'none',
        transform,
        transformOrigin: 'bottom left',
      }}
    >
      <div className={`${open ? 'cate-slide-up-in' : 'cate-slide-down-out'} relative rounded-t-lg bg-surface-1 card-outline`}>
        <div className={SCROLL} style={{ maxHeight: 'min(520px, 60vh)' }}>{children}</div>
        {/* The bar's shade falling on the card where it emerges. */}
        <div className="pointer-events-none absolute inset-x-0 bottom-0 h-2" style={{ background: 'linear-gradient(to top, rgba(0,0,0,0.2), transparent)' }} />
      </div>
    </FloatingLayer>
  )
}
