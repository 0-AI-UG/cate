// The rows of an action bar's popup, some of which open a view: resting on such
// a row turns it into its view, in place, and pointing at another row turns it
// back. The popup grows up from the bar, so the rows under it stay where they
// are. Enter, a digit, → or a click open a view too, and ← leaves it.
//
// A view that pins itself (work with several steps) has the popup to itself
// until it lets go.

import { useEffect, useLayoutEffect, useRef, useState, type MouseEvent, type ReactNode } from 'react'
import { isTextEntry } from '../textEntry'
import type { ActionBarFlyoutState } from './ActionBar'
import { useHoverIntent } from './HoverIntent'
import { MENU_SEPARATOR, MenuList, type MenuEntry, type MenuRow } from './Menu'

export interface ActionBarView extends Pick<MenuRow, 'id' | 'label' | 'icon' | 'action'> {
  /** What the row turns into. `pin` keeps it, alone in the popup, until it is
   *  let go or the popup is dismissed. */
  render(controls: { pin(on: boolean): void }): ReactNode
}

const reducedMotion = (): boolean => !!window.matchMedia?.('(prefers-reduced-motion: reduce)').matches
const MORPH = { duration: 200, easing: 'cubic-bezier(0.2, 0.8, 0.2, 1)' }

export function ActionBarMenu({ flyout, label, views, entries, onPick }: {
  flyout: ActionBarFlyoutState
  label: string
  /** The rows that open a view, over the others. */
  views: readonly ActionBarView[]
  entries: readonly MenuEntry[]
  onPick(id: string): void
}): JSX.Element {
  const view = views.find(({ id }) => id === flyout.view)
  const viewId = view?.id ?? null
  const [pinnedId, setPinnedId] = useState<string | null>(null)
  const pinned = viewId !== null && pinnedId === viewId
  const box = useRef<HTMLDivElement>(null)
  const viewBox = useRef<HTMLDivElement>(null)
  /** The view, or the row of one, the pointer is on. */
  const over = useRef<string | null>(null)
  /** The row the pointer is on, still active as the rows are drawn anew. */
  const active = useRef<string | null>(null)

  const hover = useHoverIntent({
    open: () => { if (over.current !== null && over.current !== viewId) flyout.showView(over.current) },
    close: () => {
      const focused = document.activeElement
      if (viewId === null || pinned || (viewBox.current?.contains(focused) && isTextEntry(focused))) return
      flyout.showView(null)
    },
  })
  const onMouseOver = (event: MouseEvent) => {
    // Something is being dragged out.
    if (event.buttons & 1) return
    const target = event.target as Element
    // What a view opens elsewhere is not a row here.
    if (!box.current?.contains(target)) return
    const next = target.closest<HTMLElement>('[data-menu-view]')?.dataset.menuView ?? null
    if (next === over.current) return
    over.current = next
    const area = { currentTarget: viewBox.current }
    if (next === null) hover.leave(area)
    else hover.enter(area)
  }

  useEffect(() => { if (viewId === null) setPinnedId(null) }, [viewId])

  // Whatever is in it, the popup glides from the height it shows to the one its
  // content needs, its last row in place.
  const content = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    const el = box.current
    const inner = content.current
    if (!el || !inner || typeof ResizeObserver === 'undefined') return
    let settled = inner.offsetHeight
    let glide: Animation | null = null
    const observer = new ResizeObserver(() => {
      const to = inner.offsetHeight
      if (to === settled) return
      const from = glide?.playState === 'running' ? el.offsetHeight : settled
      settled = to
      glide?.cancel()
      if (!reducedMotion()) glide = el.animate([{ height: `${from}px` }, { height: `${to}px` }], MORPH)
    })
    observer.observe(inner)
    return () => { observer.disconnect(); glide?.cancel() }
  }, [])
  useLayoutEffect(() => {
    if (viewId !== null && !reducedMotion()) viewBox.current?.animate?.([{ opacity: 0 }, { opacity: 1 }], MORPH)
  }, [viewId])

  const rows: MenuEntry[] = views.filter(({ id }) => id !== viewId)
    .map(({ id, label: name, icon, action }) => ({ id, label: name, icon, action, opensView: true }))
  return (
    <div ref={box} onMouseOver={onMouseOver} onMouseLeave={() => { over.current = null; hover.cancel() }} className="flex w-full flex-col justify-end overflow-hidden">
      <div ref={content} className="shrink-0">
        {view && (
          <div
            ref={viewBox}
            key={view.id}
            data-menu-view={view.id}
            onKeyDown={(event) => {
              if (event.key !== 'ArrowLeft' || event.defaultPrevented || pinned || isTextEntry(event.target as Element) || !event.currentTarget.contains(event.target as Element)) return
              event.preventDefault()
              flyout.showView(null)
            }}
          >
            {view.render({ pin: (on) => { flyout.pin(on); setPinnedId(on ? view.id : null) } })}
          </div>
        )}
        {!pinned && (
          <>
            {view && <div role="separator" className={`${MENU_SEPARATOR} !mx-3 !my-0`} />}
            <MenuList
              // Drawn anew, so the keys go to the view, and back.
              key={viewId ?? ''}
              label={label}
              autoFocus={!view}
              initialId={active.current ?? undefined}
              onHighlight={(id) => { active.current = id }}
              className="w-full p-1"
              entries={[...rows, ...entries]}
              onPick={(id) => { if (views.some((one) => one.id === id)) flyout.showView(id); else onPick(id) }}
            />
          </>
        )}
      </div>
    </div>
  )
}
