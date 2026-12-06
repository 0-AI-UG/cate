// BrowserMenu: the URL bar's "⋯" and its menu, a `MenuButton`, so it has
// every menu's keys.
import { useEffect, useState } from 'react'
import { Bookmark as BookmarkSimple, History as ClockCounterClockwise, Minus, Monitor, Plus, Settings as Gear, Key } from 'lucide-react'
import { clientUi } from '@kernel/interaction'
import { MenuButton, MoreIcon, type MenuEntry } from '../../../kernel/interaction'
import type { BrowserBookmark } from '@services/browser/contract'
import type { BrowserViewport } from '@panels/browser/contract'
import { BrowserFavicon } from './BrowserFavicon'
import { BROWSER_VIEWPORT_PRESETS, faviconForUrl } from '@panels/browser/contract'

interface Props {
  bookmarks: BrowserBookmark[]
  onNewTab: () => void
  onNavigate: (url: string) => void
  onOpenHistory: () => void
  onOpenPasswordManager: () => void
  zoomPercent: number
  onZoomOut: () => void
  onZoomIn: () => void
  onZoomReset: () => void
  viewport: BrowserViewport
  onViewportChange: (viewport: BrowserViewport) => void
  /** Classes of the "⋯" button. */
  className: string
}

const BOOKMARK = 'bookmark:'
const VIEWPORT = 'viewport:'
const WIDTH = 224

const VIEWPORT_OPTIONS: { preset: BrowserViewport['preset']; label: string }[] = [
  { preset: 'compact', label: 'Fit panel' },
  { preset: 'desktop', label: 'Desktop' },
  { preset: 'mobile', label: 'Mobile' },
  { preset: 'custom', label: 'Custom' },
]

export function BrowserMenu({
  bookmarks,
  onNewTab,
  onNavigate,
  onOpenHistory,
  onOpenPasswordManager,
  zoomPercent,
  onZoomOut,
  onZoomIn,
  onZoomReset,
  viewport,
  onViewportChange,
  className,
}: Props): JSX.Element {
  const [width, setWidth] = useState('')
  const [height, setHeight] = useState('')
  useEffect(() => {
    setWidth(viewport.preset === 'compact' ? '1280' : String(viewport.width))
    setHeight(viewport.preset === 'compact' ? '800' : String(viewport.height))
  }, [viewport])
  const validSize = Number.isSafeInteger(Number(width)) && Number(width) > 0
    && Number.isSafeInteger(Number(height)) && Number(height) > 0

  const setPreset = (preset: BrowserViewport['preset']): void => {
    if (preset === 'compact') onViewportChange({ preset: 'compact' })
    else if (preset === 'mobile' || preset === 'desktop') onViewportChange({ preset, ...BROWSER_VIEWPORT_PRESETS[preset] })
    else onViewportChange({
      preset: 'custom',
      width: viewport.preset === 'compact' ? 1280 : viewport.width,
      height: viewport.preset === 'compact' ? 800 : viewport.height,
    })
  }
  const pick = (id: string): void => {
    if (id === 'newTab') onNewTab()
    else if (id === 'history') onOpenHistory()
    else if (id === 'passwords') onOpenPasswordManager()
    else if (id === 'settings') clientUi().openSettings('workspace-browser')
    else if (id.startsWith(BOOKMARK)) onNavigate(id.slice(BOOKMARK.length))
    else if (id.startsWith(VIEWPORT)) setPreset(id.slice(VIEWPORT.length) as BrowserViewport['preset'])
  }
  const zoomRow = (
    <div className="flex h-8 items-center gap-3 px-2 text-[13px] text-primary">
      <span className="flex-1">Zoom</span>
      <div className="flex h-7 items-center overflow-hidden rounded-md border border-subtle bg-surface-2">
        <button
          type="button"
          onClick={onZoomOut}
          disabled={zoomPercent <= 25}
          className="flex h-7 w-7 items-center justify-center text-secondary transition-colors hover:bg-hover hover:text-primary focus-visible:bg-hover disabled:opacity-30 disabled:hover:bg-transparent"
          aria-label="Zoom out"
        >
          <Minus size={13} />
        </button>
        <button
          type="button"
          onClick={onZoomReset}
          className="h-5 min-w-12 border-x border-subtle px-1.5 text-center text-xs tabular-nums text-primary transition-colors hover:bg-hover focus-visible:bg-hover"
          aria-label="Reset zoom"
        >
          {zoomPercent}%
        </button>
        <button
          type="button"
          onClick={onZoomIn}
          disabled={zoomPercent >= 500}
          className="flex h-7 w-7 items-center justify-center text-secondary transition-colors hover:bg-hover hover:text-primary focus-visible:bg-hover disabled:opacity-30 disabled:hover:bg-transparent"
          aria-label="Zoom in"
        >
          <Plus size={13} />
        </button>
      </div>
    </div>
  )
  // Desktop, mobile and custom take an exact size.
  const sizeRow = viewport.preset === 'compact' ? null : (
    <form
      className="flex items-end gap-1.5 px-2.5 py-1.5"
      onSubmit={(event) => {
        event.preventDefault()
        if (validSize) onViewportChange({ preset: 'custom', width: Number(width), height: Number(height) })
      }}
    >
      <label className="min-w-0 flex-1 text-xs text-secondary">
        Width
        <input
          type="number" min="1" step="1" required value={width}
          onChange={(event) => setWidth(event.target.value)}
          className="mt-1 h-7 w-full rounded-md border border-subtle bg-surface-2 px-1.5 text-xs text-primary"
        />
      </label>
      <label className="min-w-0 flex-1 text-xs text-secondary">
        Height
        <input
          type="number" min="1" step="1" required value={height}
          onChange={(event) => setHeight(event.target.value)}
          className="mt-1 h-7 w-full rounded-md border border-subtle bg-surface-2 px-1.5 text-xs text-primary"
        />
      </label>
      <button
        type="submit" disabled={!validSize}
        className="h-7 rounded-md border border-subtle px-2 text-xs text-primary hover:bg-hover focus-visible:bg-hover disabled:opacity-30"
      >
        Apply
      </button>
    </form>
  )
  const icon = 'shrink-0 text-secondary'
  const entries: MenuEntry[] = [
    { id: 'newTab', label: 'New tab', icon: <Plus size={15} className={icon} /> },
    {
      id: 'bookmarks',
      label: 'Bookmarks',
      icon: <BookmarkSimple size={15} className={icon} />,
      enabled: bookmarks.length > 0,
      submenu: bookmarks.map((bookmark) => ({
        id: `${BOOKMARK}${bookmark.url}`,
        label: bookmark.title || bookmark.url,
        icon: <BrowserFavicon src={faviconForUrl(bookmark.url)} size={13} />,
      })),
    },
    { id: 'history', label: 'History', icon: <ClockCounterClockwise size={15} className={icon} /> },
    { id: 'passwords', label: 'Passwords and autofill', icon: <Key size={15} className={icon} /> },
    { type: 'separator' },
    { type: 'custom', key: 'zoom', node: zoomRow },
    {
      id: 'viewport',
      label: 'Viewport',
      icon: <Monitor size={15} className={icon} />,
      submenu: VIEWPORT_OPTIONS.map(({ preset, label }) => ({ id: `${VIEWPORT}${preset}`, label, checked: viewport.preset === preset })),
    },
    ...(sizeRow ? [{ type: 'custom' as const, key: 'size', node: sizeRow }] : []),
    { type: 'separator' },
    { id: 'settings', label: 'Browser settings…', icon: <Gear size={15} className={icon} /> },
  ]

  return (
    <MenuButton label="Browser menu" tooltip="Browser menu" entries={entries} onPick={pick} width={WIDTH} className={className} openClassName="bg-hover text-primary">
      <MoreIcon size={15} />
    </MenuButton>
  )
}
