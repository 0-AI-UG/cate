// BrowserMenu: the URL bar's "⋯" and its menu, a `MenuButton`, so it has
// every menu's keys.
import { Bookmark as BookmarkSimple, History as ClockCounterClockwise, Monitor, Plus, Settings as Gear, Key } from 'lucide-react'
import { clientUi } from '@kernel/interaction'
import { ICON_BUTTON_OPEN, MenuButton, MoreIcon, NumberInput, ZoomControl, iconButtonClassName, type MenuEntry } from '../../../kernel/interaction'
import type { BrowserBookmark } from '@services/browser/contract'
import type { BrowserViewport } from '@panels/browser/contract'
import { BrowserFavicon } from './BrowserFavicon'
import { BROWSER_VIEWPORT_PRESETS, BROWSER_ZOOM_FACTORS, faviconForUrl } from '@panels/browser/contract'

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
}

const BOOKMARK = 'bookmark:'
const VIEWPORT = 'viewport:'
const WIDTH = 224
const ZOOM_MIN = BROWSER_ZOOM_FACTORS[0] * 100
const ZOOM_MAX = BROWSER_ZOOM_FACTORS[BROWSER_ZOOM_FACTORS.length - 1] * 100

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
}: Props): JSX.Element {
  // What "Fit panel" becomes when a size is given instead.
  const size = viewport.preset === 'compact' ? BROWSER_VIEWPORT_PRESETS.desktop : viewport
  const setSize = (next: { width?: number; height?: number }): void =>
    onViewportChange({ preset: 'custom', width: size.width, height: size.height, ...next })
  const setPreset = (preset: BrowserViewport['preset']): void => {
    if (preset === 'compact') onViewportChange({ preset: 'compact' })
    else if (preset === 'mobile' || preset === 'desktop') onViewportChange({ preset, ...BROWSER_VIEWPORT_PRESETS[preset] })
    else setSize({})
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
      <ZoomControl percent={zoomPercent} min={ZOOM_MIN} max={ZOOM_MAX} onZoomOut={onZoomOut} onZoomIn={onZoomIn} onReset={onZoomReset} />
    </div>
  )
  // Any size but a preset's is a custom one.
  const sizeRow = (
    <div role="group" aria-label="Viewport size" className="flex items-center gap-1.5 px-2 py-1 text-[13px] text-primary">
      <span className="flex-1">Size</span>
      <NumberInput label="Viewport width" value={size.width} min={1} onChange={(width) => setSize({ width })} widthClassName="w-16" />
      <span aria-hidden className="text-muted">×</span>
      <NumberInput label="Viewport height" value={size.height} min={1} onChange={(height) => setSize({ height })} widthClassName="w-16" />
    </div>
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
      submenu: [
        ...VIEWPORT_OPTIONS.map(({ preset, label }) => ({ id: `${VIEWPORT}${preset}`, label, checked: viewport.preset === preset })),
        { type: 'separator' },
        { type: 'custom', key: 'size', node: sizeRow },
      ],
    },
    { type: 'separator' },
    { id: 'settings', label: 'Browser settings…', icon: <Gear size={15} className={icon} /> },
  ]

  return (
    <MenuButton label="Browser menu" tooltip="Browser menu" entries={entries} onPick={pick} width={WIDTH} className={iconButtonClassName({ bar: true })} openClassName={ICON_BUTTON_OPEN}>
      <MoreIcon size={15} />
    </MenuButton>
  )
}
