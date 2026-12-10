// Window chrome pieces ui/app draws: the reopen-sidebar button and the
// modal and header of application overlays. The space window controls take (macOS
// traffic lights) comes from the desktop port; other shells report none.

import { createContext, useContext, useSyncExternalStore, type CSSProperties, type ReactNode } from 'react'
import { X } from 'lucide-react'
import { ESCAPE_KEY, Modal, Tooltip } from '../../kernel/interaction'
import { desktopPort, subscribeDesktopPort } from '../desktop'
import { useUIStore } from '../state/uiStore'

const REOPEN_BUTTON_WIDTH = 40

/** The sidebar toggle's glyph: a window with the sidebar split on the left. The
 *  sidebar pane fills in while the sidebar is hidden, and the fill fades as it
 *  opens or closes. */
export function SidebarToggleIcon({ filled, size = 16 }: { filled: boolean; size?: number }): JSX.Element {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2} strokeLinecap="round" strokeLinejoin="round" aria-hidden>
      <path d="M5 3h4v18H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z" fill="currentColor" stroke="none" style={{ opacity: filled ? 0.9 : 0, transition: 'opacity 200ms ease-in-out' }} />
      <rect width="18" height="18" x="3" y="3" rx="2" />
      <path d="M9 3v18" />
    </svg>
  )
}

function subscribeInset(listener: () => void): () => void {
  let off = desktopPort()?.onWindowControlsInsetChange(listener) ?? (() => {})
  const offPort = subscribeDesktopPort(() => {
    off()
    off = desktopPort()?.onWindowControlsInsetChange(listener) ?? (() => {})
    listener()
  })
  return () => { off(); offPort() }
}

/** Width the window controls take at the top left, in px. */
export function useWindowControlsInset(): number {
  return useSyncExternalStore(subscribeInset, () => desktopPort()?.windowControlsInset() ?? 0)
}

/** Space content at the top left leaves while the sidebar is hidden (window
 *  controls plus the reopen button). */
export function useLeftChromeInset(): number {
  const hidden = useUIStore((s) => s.sidebarHidden)
  const controls = useWindowControlsInset()
  return hidden ? controls + REOPEN_BUTTON_WIDTH : 0
}

export function LeftSidebarReopen(): JSX.Element | null {
  const hidden = useUIStore((s) => s.sidebarHidden)
  const controls = useWindowControlsInset()
  if (!hidden) return null
  return (
    <div
      className="absolute top-0 left-0 z-40 flex items-center select-none"
      style={{ height: 36, paddingLeft: controls || 8, WebkitAppRegion: 'no-drag' } as CSSProperties}
    >
      <Tooltip action="toggleSidebar" label="Show sidebar" placement="bottom">
        <button
          type="button"
          aria-label="Show sidebar"
          onClick={() => useUIStore.getState().setSidebarHidden(false)}
          className="flex items-center justify-center w-6 h-6 rounded-md text-muted hover:text-primary hover:bg-hover transition-colors"
        >
          <SidebarToggleIcon filled />
        </button>
      </Tooltip>
    </div>
  )
}

/** Application overlays (settings, What's New, repository, usage) are
 *  modals: one large card over the workspace. The view draws its own
 *  `OverlayHeader`, which carries the close button. */
const OverlayCloseContext = createContext<(() => void) | null>(null)

export function OverlayModal({ onClose, label, width = 'min(1040px, 92vw)', height = 'min(820px, 76vh)', onEscape, children }: {
  onClose: () => void
  /** Accessible name of the dialog. */
  label: string
  width?: number | string
  height?: number | string
  /** Runs on Escape instead of closing (settings clears its search first). */
  onEscape?: () => void
  children: ReactNode
}): JSX.Element {
  return (
    <Modal onClose={onClose} width={width} height={height} onEscape={onEscape} escapeLabel={null} blocksShortcuts={false} ariaLabel={label} bodyClassName="relative flex min-h-0 flex-1 flex-col text-primary">
      <OverlayCloseContext.Provider value={onClose}>{children}</OverlayCloseContext.Provider>
    </Modal>
  )
}

/** The header of an application overlay: its title, actions and close. */
export function OverlayHeader({ title, children, toolbar, fade = true }: {
  title: string
  children?: ReactNode
  toolbar?: ReactNode
  fade?: boolean
}): JSX.Element {
  const close = useContext(OverlayCloseContext)
  return (
    <header
      className={`relative z-10 shrink-0 bg-surface-1 text-primary ${fade ? 'after:pointer-events-none after:absolute after:inset-x-0 after:top-full after:h-4 after:bg-gradient-to-b after:from-surface-1 after:to-transparent' : ''}`}
    >
      <div className="flex h-11 items-center gap-2 pl-5 pr-3">
        <h1 className="min-w-0 flex-1 truncate text-[13.5px] font-medium">{title}</h1>
        {children && <div className="flex shrink-0 items-center gap-2">{children}</div>}
        {close && (
          <Tooltip label="Close" keys={ESCAPE_KEY}>
            <button
              type="button"
              aria-label="Close"
              onClick={close}
              className="flex h-7 w-7 items-center justify-center rounded-md text-muted transition-colors hover:bg-hover hover:text-primary"
            >
              <X size={14} />
            </button>
          </Tooltip>
        )}
      </div>
      {toolbar}
    </header>
  )
}
