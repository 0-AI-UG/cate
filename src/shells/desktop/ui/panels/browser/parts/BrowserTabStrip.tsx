// BrowserTabStrip: a horizontal Safari-style tab bar rendered directly above
// the URL bar. Pinned tabs come first as compact favicon-only chips; the rest
// render as favicon + title, with the active tab lifted onto a lighter surface.
// A trailing "+" opens a new tab. Middle-click closes a tab; right-click opens
// its menu (pin or unpin, close).
import { useRef, useState, type MouseEvent as ReactMouseEvent, type PointerEvent as ReactPointerEvent } from 'react'
import { Plus, X } from 'lucide-react'
import { BROWSER_NEW_TAB_URL } from '@services/browser/contract'
import type { BrowserTab as SessionTab } from '@panels/browser/contract'
import { BrowserFavicon } from './BrowserFavicon'
import { faviconForUrl } from '@panels/browser/contract'
import { clientUi } from '@kernel/interaction'
import { Tooltip } from '../../../kernel/interaction'

type BrowserTab = Pick<SessionTab, 'id' | 'url' | 'title'> & { favicon?: string | null; pinned?: boolean }

interface Props {
  tabs: BrowserTab[]
  activeTabId: string
  onSelect: (id: string) => void
  onClose: (id: string) => void
  onNewTab: () => void
  onTogglePin: (id: string) => void
}

export function BrowserTabStrip({ tabs, activeTabId, onSelect, onClose, onNewTab, onTogglePin }: Props): JSX.Element | null {
  const pinned = tabs.filter((t) => t.pinned)
  const unpinned = tabs.filter((t) => !t.pinned)
  const dragRef = useRef<{
    pointerId: number
    startX: number
    startY: number
    startScrollLeft: number
    moved: boolean
  } | null>(null)
  const suppressNextClickRef = useRef(false)
  const [isDragging, setIsDragging] = useState(false)
  const labelFor = (tab: BrowserTab): string =>
    tab.title || (tab.url === BROWSER_NEW_TAB_URL ? 'New Tab' : tab.url) || 'New Tab'

  const openTabMenu = async (event: ReactMouseEvent, tab: BrowserTab): Promise<void> => {
    event.preventDefault()
    event.stopPropagation()
    const others = tabs.filter((other) => other.id !== tab.id)
    const id = await clientUi().showContextMenu([
      { id: 'pin', label: tab.pinned ? 'Unpin Tab' : 'Pin Tab' },
      { type: 'separator' },
      { id: 'close', label: 'Close Tab' },
      { id: 'close-others', label: 'Close Other Tabs', enabled: others.length > 0 },
    ])
    if (id === 'pin') onTogglePin(tab.id)
    else if (id === 'close') onClose(tab.id)
    else if (id === 'close-others') for (const other of others) onClose(other.id)
  }

  const handlePointerDown = (event: ReactPointerEvent<HTMLDivElement>): void => {
    if (event.button !== 0) return
    // If a previous drag ended without Chromium emitting its compatibility
    // click, a new press is unambiguously a fresh interaction.
    suppressNextClickRef.current = false
    if (event.target instanceof Element && event.target.closest('button')) return
    if (event.currentTarget.scrollWidth <= event.currentTarget.clientWidth) return
    dragRef.current = {
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      startScrollLeft: event.currentTarget.scrollLeft,
      moved: false,
    }
  }

  const handlePointerMove = (event: ReactPointerEvent<HTMLDivElement>): void => {
    const drag = dragRef.current
    if (!drag || drag.pointerId !== event.pointerId) return
    const deltaX = event.clientX - drag.startX
    const deltaY = event.clientY - drag.startY
    if (!drag.moved) {
      if (Math.abs(deltaX) < 4 || Math.abs(deltaX) <= Math.abs(deltaY)) return
      drag.moved = true
      setIsDragging(true)
      // Captured only once it is a drag: a captured press clicks the strip,
      // never the tab under it.
      try { event.currentTarget.setPointerCapture(event.pointerId) } catch { /* unsupported */ }
    }
    event.preventDefault()
    event.currentTarget.scrollLeft = drag.startScrollLeft - deltaX
  }

  const finishPointerDrag = (
    event: ReactPointerEvent<HTMLDivElement>,
    suppressClick = true,
  ): void => {
    const drag = dragRef.current
    if (!drag || drag.pointerId !== event.pointerId) return
    suppressNextClickRef.current = suppressClick && drag.moved
    dragRef.current = null
    setIsDragging(false)
    try { event.currentTarget.releasePointerCapture(event.pointerId) } catch { /* unsupported */ }
  }

  return (
    <div
      className={`flex h-[var(--bar-h)] shrink-0 touch-pan-y items-center gap-1 overflow-x-auto bg-surface-1 px-[var(--bar-pad)] no-scrollbar ${
        isDragging ? 'cursor-grabbing select-none' : ''
      }`}
      aria-label="Browser tabs"
      onPointerDown={handlePointerDown}
      onPointerMove={handlePointerMove}
      onPointerUp={finishPointerDrag}
      onPointerCancel={(event) => finishPointerDrag(event, false)}
      onClickCapture={(event) => {
        if (!suppressNextClickRef.current) return
        suppressNextClickRef.current = false
        event.preventDefault()
        event.stopPropagation()
      }}
    >
      {/* Pinned: favicon-only chips */}
      {pinned.map((tab) => {
        const isActive = tab.id === activeTabId
        return (
          <Tooltip key={tab.id} label={labelFor(tab)}>
            <button
              onClick={() => onSelect(tab.id)}
              onAuxClick={(e) => { if (e.button === 1) { e.preventDefault(); onClose(tab.id) } }}
              onContextMenu={(e) => void openTabMenu(e, tab)}
              className={`flex h-[var(--ctl-h)] w-7 shrink-0 items-center justify-center rounded-[var(--node-tab-radius,6px)] transition-colors ${
                isActive ? 'bg-surface-2 text-primary' : 'text-muted hover:bg-hover'
              }`}
              aria-label={labelFor(tab)}
            >
              <BrowserFavicon src={tab.favicon ?? faviconForUrl(tab.url)} size={13} />
            </button>
          </Tooltip>
        )
      })}

      {/* Divider between pinned chips and the regular tabs */}
      {pinned.length > 0 && unpinned.length > 0 && (
        <div className="h-4 w-px shrink-0 bg-subtle" />
      )}

      {/* Regular tabs: favicon + title */}
      {unpinned.map((tab) => {
        const isActive = tab.id === activeTabId
        return (
          <div
            key={tab.id}
            onClick={() => onSelect(tab.id)}
            onAuxClick={(e) => { if (e.button === 1) { e.preventDefault(); onClose(tab.id) } }}
            onContextMenu={(e) => void openTabMenu(e, tab)}
            title={labelFor(tab)}
            className={`group flex h-[var(--ctl-h)] min-w-[104px] max-w-[200px] cursor-pointer select-none items-center gap-1.5 rounded-[var(--node-tab-radius,6px)] pl-2.5 pr-1 transition-colors ${
              isActive ? 'bg-surface-2 text-primary' : 'text-muted hover:text-secondary hover:bg-hover'
            }`}
          >
            <BrowserFavicon src={tab.favicon ?? faviconForUrl(tab.url)} size={13} />
            <span className="min-w-0 flex-1 truncate text-[12px]">{labelFor(tab)}</span>
            <button
              onClick={(e) => { e.stopPropagation(); onClose(tab.id) }}
              className={`flex h-4 w-4 shrink-0 items-center justify-center rounded-md text-muted transition-opacity hover:bg-hover hover:text-primary ${
                isActive ? 'opacity-70' : 'opacity-0 group-hover:opacity-100'
              }`}
              aria-label="Close tab"
            >
              <X size={11} />
            </button>
          </div>
        )
      })}

      {/* New tab */}
      <Tooltip label="New tab">
        <button
          onClick={onNewTab}
          className="flex h-[var(--ctl-h)] w-7 shrink-0 items-center justify-center rounded-[var(--node-tab-radius,6px)] text-muted transition-colors hover:bg-hover hover:text-secondary"
          aria-label="New tab"
        >
          <Plus size={14} />
        </button>
      </Tooltip>
    </div>
  )
}
