// Recent OS screenshots in the canvas action bar. The button shows the newest
// one: a click opens it, a drag drops it on a panel. Resting on it slides the
// whole recent stack up out of the bar (out to the left of the compact
// column), where each one opens, drags or is dismissed.

import React, { useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { Pencil, X } from 'lucide-react'
import { AttachedFlyout, FloatingLayer, MEDIA_BADGE, Tooltip, useHoverIntent } from '../../../kernel/interaction'
import { runtimesVersion, subscribeRuntimes, tryRuntimeFor } from '@kernel/rpc/client'
import { writeFileRefDrag } from '@workspace/files/contract'
import { screenshotPort, subscribeScreenshotPort, type RecentScreenshot, type ScreenshotPort } from './screenshots'
import { ScreenshotViewer } from './ScreenshotViewer'
import { CanvasToolbarButton } from './CanvasToolbarButton'

function useScreenshotPort(): ScreenshotPort | null {
  const [port, setPort] = useState(screenshotPort)
  useEffect(() => subscribeScreenshotPort(() => setPort(screenshotPort())), [])
  return port
}

/** The recent screenshots the shell reports, newest first. */
function useRecentScreenshots(port: ScreenshotPort | null) {
  const [screenshots, setScreenshots] = useState<RecentScreenshot[]>([])
  const [dismissed, setDismissed] = useState<string[]>([])
  useEffect(() => {
    if (!port) {
      setScreenshots([])
      return
    }
    const receive = (recent: RecentScreenshot[]) => {
      setScreenshots(recent)
      setDismissed(ids => ids.filter(id => recent.some(screenshot => screenshot.id === id)))
    }
    let mounted = true
    let receivedChange = false
    const unsubscribe = port.onChanged(value => {
      receivedChange = true
      receive(value)
    })
    void port.recent().then(value => {
      if (mounted && !receivedChange) receive(value)
    }).catch(() => { /* Screenshot monitoring is optional. */ })
    return () => { mounted = false; unsubscribe() }
  }, [port])
  return { screenshots, setScreenshots, dismissed, dismiss: (id: string) => setDismissed(ids => [...ids, id]) }
}

/** Starts the drag of a screenshot: a workspace screenshot is a FileRef drag;
 *  a device capture is a native drag of its file. */
function startScreenshotDrag(event: React.DragEvent, port: ScreenshotPort, screenshot: RecentScreenshot): void {
  if (screenshot.ref) {
    event.dataTransfer.effectAllowed = 'copy'
    writeFileRefDrag(event.dataTransfer, { refs: [screenshot.ref] })
    return
  }
  event.preventDefault()
  void port.drag(screenshot.id).catch(() => {
    // Keep the screenshot available if the native drag could not start.
  })
}

/** The section above the bar: every recent screenshot as a thumbnail. */
function ScreenshotShelf({ screenshots, onOpen, onDragStart, onDismiss }: {
  screenshots: RecentScreenshot[]
  onOpen(index: number): void
  onDragStart(event: React.DragEvent, screenshot: RecentScreenshot): void
  onDismiss(id: string): void
}): React.ReactElement {
  return (
    <div className="p-2" role="group" aria-label="Recent screenshots">
      <div className="flex items-baseline justify-between gap-2 px-0.5 pb-1.5">
        <span className="text-[11.5px] font-medium text-secondary">Screenshots</span>
        <span className="truncate text-[11px] text-muted">Click to view, drag onto a panel</span>
      </div>
      <div className="grid grid-cols-[repeat(auto-fill,minmax(64px,1fr))] gap-1.5">
        {screenshots.map((screenshot, index) => (
          <div key={screenshot.id} className="cate-spawn-flyout-item group relative" style={{ animationDelay: `${index * 30}ms` }}>
            <button
              type="button"
              aria-label="Open screenshot preview"
              draggable
              onClick={() => onOpen(index)}
              onDragStart={event => onDragStart(event, screenshot)}
              className="block aspect-[4/3] w-full cursor-grab overflow-hidden rounded-md bg-surface-0 p-0 ring-1 ring-[var(--border-subtle)] transition-shadow hover:ring-[var(--border-strong)] active:cursor-grabbing focus-visible:outline-none focus-visible:ring-focus-blue"
            >
              <img src={screenshot.dataUrl} alt="Recent screenshot" draggable={false} className="block h-full w-full object-cover" />
            </button>
            {screenshot.annotated && <span aria-label="Annotated screenshot" className={`pointer-events-none absolute bottom-1 left-1 flex h-3.5 w-3.5 items-center justify-center rounded-full ${MEDIA_BADGE}`}>
              <Pencil size={8} strokeWidth={2.5} />
            </span>}
            <Tooltip label="Dismiss">
              <button
                type="button"
                aria-label="Dismiss screenshot preview"
                onClick={() => onDismiss(screenshot.id)}
                className="absolute -right-1 -top-1 flex h-4 w-4 items-center justify-center rounded-full bg-surface-3 text-secondary opacity-0 shadow-sm transition-opacity duration-150 hover:text-primary group-hover:opacity-100 group-focus-within:opacity-100 focus-visible:opacity-100 motion-reduce:transition-none"
              >
                <X size={10} strokeWidth={2.5} />
              </button>
            </Tooltip>
          </div>
        ))}
      </div>
    </div>
  )
}

export function ScreenshotsButton({ workspaceId, tooltipPlacement = 'top' }: { workspaceId: string; tooltipPlacement?: 'top' | 'right' }) {
  const port = useScreenshotPort()
  const { screenshots, setScreenshots, dismissed, dismiss } = useRecentScreenshots(port)
  const [viewer, setViewer] = useState<{ screenshots: RecentScreenshot[]; initialIndex: number } | null>(null)
  const [anchor, setAnchor] = useState<DOMRect | null>(null)
  const buttonRef = useRef<HTMLButtonElement>(null)
  const dragged = useRef(false)
  // An annotated copy is readable only while its workspace is open.
  useSyncExternalStore(subscribeRuntimes, runtimesVersion)
  const hover = useHoverIntent({
    open: () => setAnchor(current => current ?? buttonRef.current?.getBoundingClientRect() ?? null),
    close: () => setAnchor(null),
  })
  const closeShelf = () => { hover.cancel(); setAnchor(null) }

  if (!port) return null
  const visible = screenshots.filter(screenshot => !dismissed.includes(screenshot.id)
    && (!screenshot.ref || tryRuntimeFor(screenshot.ref.workspaceId)))
  const viewerElement = viewer && <ScreenshotViewer port={port} workspaceId={workspaceId} {...viewer} onClose={() => setViewer(null)} onSaved={saved => {
    setScreenshots(current => [saved, ...current.filter(shot => shot.id !== saved.id)].slice(0, 5))
    setViewer(null)
  }} />
  if (!visible.length) return <>{null}{viewerElement}</>

  const open = (index: number) => {
    closeShelf()
    setViewer({ screenshots: visible, initialIndex: index })
  }
  const drag = (event: React.DragEvent, screenshot: RecentScreenshot) => {
    dragged.current = true
    startScreenshotDrag(event, port, screenshot)
  }
  const newest = visible[0]
  const shelf = <ScreenshotShelf screenshots={visible} onOpen={open} onDragStart={drag} onDismiss={dismiss} />
  // The viewer is a sibling, not a child, so its events never reach the hover
  // wrapper; it keeps its place when the stack empties.
  return (
    <>
    <div className="flex shrink-0" onMouseEnter={hover.enter} onMouseLeave={hover.leave} onDragEnd={closeShelf}>
      <CanvasToolbarButton
        ref={buttonRef}
        label={visible.length > 1 ? `${visible.length} recent screenshots` : 'Recent screenshot'}
        active={!!anchor}
        aria-expanded={!!anchor}
        tooltipPlacement={tooltipPlacement}
        tooltipSuppressed={!!anchor}
        draggable
        onPointerDown={() => { dragged.current = false }}
        onKeyDown={event => { if (event.key === 'Enter' || event.key === ' ') dragged.current = false }}
        onClick={() => { if (!dragged.current) open(0) }}
        onDragStart={event => drag(event, newest)}
        className="relative cursor-grab active:cursor-grabbing"
      >
        <img src={newest.dataUrl} alt="" draggable={false}
          className="block h-4 w-5 rounded-[3px] object-cover ring-1 ring-[var(--border-strong)]" />
        {visible.length > 1 && <span className="pointer-events-none absolute -right-1 -top-1 min-w-3.5 rounded-full border border-subtle bg-surface-3 px-0.5 text-center text-[9px] font-semibold leading-3 text-primary" aria-hidden="true">{visible.length}</span>}
        {newest.annotated && <span aria-label="Annotated screenshot" className={`pointer-events-none absolute bottom-0.5 right-0.5 flex h-2.5 w-2.5 items-center justify-center rounded-full ${MEDIA_BADGE}`}>
          <Pencil size={6} strokeWidth={3} />
        </span>}
      </CanvasToolbarButton>
      {tooltipPlacement === 'top'
        ? (
          <AttachedFlyout
            bar={buttonRef.current?.closest<HTMLElement>('[data-toolbar-card]') ?? buttonRef.current}
            open={!!anchor}
            onMouseEnter={hover.cancel}
            onMouseLeave={hover.leave}
          >
            <div onDragEnd={closeShelf}>{shelf}</div>
          </AttachedFlyout>
        )
        : anchor && (
          <FloatingLayer
            zIndex={90}
            onMouseEnter={hover.cancel}
            onMouseLeave={hover.leave}
            style={{ right: window.innerWidth - anchor.left, bottom: window.innerHeight - anchor.bottom, paddingRight: 10 }}
          >
            <div onDragEnd={closeShelf} className="cate-spawn-flyout w-[232px] rounded-lg border border-white/[0.08] bg-surface-1 shadow-[0_12px_32px_-12px_rgb(0_0_0/0.8)]" style={{ transformOrigin: 'bottom right' }}>{shelf}</div>
          </FloatingLayer>
        )}
    </div>
    {viewerElement}
    </>
  )
}
