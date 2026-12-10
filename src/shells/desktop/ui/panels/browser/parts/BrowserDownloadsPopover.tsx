import { useEffect, useRef, type RefObject } from 'react'
import { CircleCheck as CheckCircle, Download as DownloadSimple, FolderOpen, CircleAlert as WarningCircle, X } from 'lucide-react'
import { PopoverSurface, useDismissableLayer, useListNavigation, useViewportPopoverPosition } from '../../../kernel/interaction'
import type { BrowserDownload } from '@panels/browser/contract'

/** A download as the view shows it; `local` when this client downloaded it
 *  and so can open, reveal or cancel it. */
export type BrowserPanelDownload = BrowserDownload & { local: boolean }

interface Props {
  downloads: BrowserPanelDownload[]
  onAction: (download: BrowserPanelDownload, action: 'cancel' | 'open' | 'show') => void
  onClose: () => void
  triggerRef: RefObject<HTMLElement | null>
}

const WIDTH = 320

function formatBytes(value: number): string {
  if (value < 1024) return `${value} B`
  if (value < 1024 ** 2) return `${(value / 1024).toFixed(1)} KB`
  if (value < 1024 ** 3) return `${(value / 1024 ** 2).toFixed(1)} MB`
  return `${(value / 1024 ** 3).toFixed(1)} GB`
}

function downloadStatus(download: BrowserPanelDownload): string {
  if (download.state === 'completed') return formatBytes(download.totalBytes || download.receivedBytes)
  if (download.state === 'cancelled') return 'Cancelled'
  if (download.state === 'interrupted') return 'Failed'
  if (download.state === 'paused') return 'Paused'
  if (download.totalBytes > 0) {
    return `${formatBytes(download.receivedBytes)} of ${formatBytes(download.totalBytes)}`
  }
  return `${formatBytes(download.receivedBytes)} downloaded`
}

export function BrowserDownloadsPopover({ downloads, onAction, onClose, triggerRef }: Props): JSX.Element {
  const surface = useRef<HTMLDivElement>(null)
  const ref = useRef<HTMLDivElement>(null)

  useDismissableLayer({ open: true, contentRef: surface, triggerRefs: [triggerRef], onDismiss: onClose })
  // Under its button, right edges aligned, kept inside the window.
  const { pos, portalTarget } = useViewportPopoverPosition(triggerRef, true, (rect, scale) => ({
    left: Math.max(8, Math.min(rect.right - WIDTH * scale, window.innerWidth - WIDTH * scale - 8)),
    gap: 4,
  }), surface)
  // Every list's keys: ↑/↓, Enter and 1–9 open a finished download.
  const canOpen = (download: BrowserPanelDownload): boolean => download.state === 'completed' && download.local
  const nav = useListNavigation({
    count: downloads.length,
    initial: -1,
    isEnabled: (index) => canOpen(downloads[index]),
    onPick: (index) => onAction(downloads[index], 'open'),
  })
  const shown = pos !== null
  useEffect(() => { if (shown) ref.current?.focus({ preventScroll: true }) }, [shown])

  return (
    <PopoverSurface popoverRef={surface} pos={pos} portalTarget={portalTarget} width={WIDTH} className="overflow-hidden">
      <div
        ref={ref}
        tabIndex={-1}
        data-menu-keys=""
        onKeyDown={nav.onKeyDown}
        data-browser-downloads-popover
        className="outline-none"
        onMouseDown={(event) => event.stopPropagation()}
      >
        <div className="flex h-8 items-center border-b border-subtle px-3">
          <span className="flex-1 text-[13px] font-medium text-primary">Downloads</span>
          <button
            type="button"
            onClick={onClose}
            className="rounded-md p-1 text-muted hover:bg-hover hover:text-primary"
            aria-label="Close downloads"
          >
            <X size={14} />
          </button>
        </div>
        <div className="max-h-80 overflow-y-auto p-1">
          {downloads.map((download, index) => {
            const active = download.state === 'progressing' || download.state === 'paused'
            const progress = download.totalBytes > 0
              ? Math.min(100, download.receivedBytes / download.totalBytes * 100)
              : 0
            return (
              <div key={download.id} className={`flex items-center gap-2 rounded-md px-2 py-1.5 hover:bg-hover ${index === nav.active ? 'bg-row-selected' : ''}`}>
                {download.state === 'completed' ? (
                  <CheckCircle size={20} className="shrink-0 text-agent" />
                ) : download.state === 'interrupted' ? (
                  <WarningCircle size={20} className="shrink-0 text-danger" />
                ) : (
                  <DownloadSimple size={20} className="shrink-0 text-secondary" />
                )}
                <button
                  type="button"
                  {...nav.rowProps(index)}
                  className="flex min-w-0 flex-1 items-center gap-2 text-left disabled:cursor-default"
                ><div className="min-w-0 flex-1">
                  <div className="truncate text-[13px] text-primary">{download.filename}</div>
                  <div className="mt-0.5 text-xs text-muted">{downloadStatus(download)}</div>
                  {active && download.totalBytes > 0 && (
                    <div className="mt-1.5 h-1 overflow-hidden rounded-full bg-surface-5">
                      <div className="h-full rounded-full bg-agent" style={{ width: `${progress}%` }} />
                    </div>
                  )}
                </div></button>
                {!download.local ? null : active ? (
                  <button
                    type="button"
                    onClick={() => onAction(download, 'cancel')}
                    className="rounded-md p-1.5 text-muted hover:bg-surface-4 hover:text-primary"
                    aria-label={`Cancel ${download.filename}`}
                  >
                    <X size={14} />
                  </button>
                ) : download.state === 'completed' ? (
                  <button
                    type="button"
                    onClick={() => onAction(download, 'show')}
                    className="rounded-md p-1.5 text-muted hover:bg-surface-4 hover:text-primary"
                    aria-label={`Show ${download.filename} in folder`}
                  >
                    <FolderOpen size={15} />
                  </button>
                ) : null}
              </div>
            )
          })}
        </div>
      </div>
    </PopoverSurface>
  )
}
