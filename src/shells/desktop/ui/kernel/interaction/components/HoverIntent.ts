// Hover intent for menus that open on rest: open after a short rest, close
// after a short grace so the pointer can travel from the trigger into the menu.
// A menu opened from inside it (a row's "⋯", a selector) is part of it: while
// one is open, leaving does not close it, so the pointer can go to that menu
// even where it sits outside. It closes on the next leave once that menu is gone.

import { useCallback, useEffect, useRef } from 'react'
import { ownsOpenLayer } from './layerOwnership'

export const HOVER_OPEN_MS = 140
export const HOVER_CLOSE_MS = 180

/** The element a hover handler is on (a React mouse event). */
type HoverEvent = { currentTarget: EventTarget | null }

export interface HoverIntent {
  /** Pointer entered the trigger or the menu. */
  enter(event?: HoverEvent): void
  /** Pointer left the trigger or the menu. */
  leave(event?: HoverEvent): void
  /** Drops a pending open or close. */
  cancel(): void
}

/** `open` runs after a rest on the trigger, `close` after leaving both. */
export function useHoverIntent({ open, close, enabled = true }: { open(): void; close(): void; enabled?: boolean }): HoverIntent {
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const latest = useRef({ open, close, enabled })
  latest.current = { open, close, enabled }
  // The trigger and menu elements, learnt from their enter and leave events.
  const areas = useRef(new Set<Element>())
  const track = (event?: HoverEvent): void => {
    if (event?.currentTarget instanceof Element) areas.current.add(event.currentTarget)
  }
  const cancel = useCallback(() => {
    if (timer.current) clearTimeout(timer.current)
    timer.current = null
  }, [])
  const enter = useCallback((event?: HoverEvent) => {
    cancel()
    track(event)
    if (latest.current.enabled) timer.current = setTimeout(() => latest.current.open(), HOVER_OPEN_MS)
  }, [cancel])
  const leave = useCallback((event?: HoverEvent) => {
    cancel()
    track(event)
    timer.current = setTimeout(() => {
      timer.current = null
      for (const area of areas.current) if (!area.isConnected) areas.current.delete(area)
      if ([...areas.current].some(ownsOpenLayer)) return
      latest.current.close()
    }, HOVER_CLOSE_MS)
  }, [cancel])
  useEffect(() => cancel, [cancel])
  return { enter, leave, cancel }
}
