// A recent screenshot opened from the action bar: the shared modal card (a
// title row carrying the drawing tools and the actions, the image on a sunken
// well, a footer of key hints and the zoom), stepping through the stack with
// the arrows.

import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { ChevronLeft, ChevronRight, Download, Image as ImageIcon, Minus, Pencil, Plus, X } from 'lucide-react'
import { storedShortcut } from '@kernel/interaction/contract'
import { BACKDROP, CARD_SURFACE, DialogFooter, ESCAPE_KEY, LoadingState, Tooltip, isTextEntry, useEscapeLayer } from '../../../kernel/interaction'
import { saveAnnotatedScreenshot, type RecentScreenshot, type ScreenshotPort } from './screenshots'
import { ScreenshotDrawing } from './ScreenshotDrawing'

/** The arrow keys that step through the screenshots. */
const PREVIOUS_KEY = storedShortcut('←')
const NEXT_KEY = storedShortcut('→')

/** Space around the image the fit leaves: the card's inset from the window,
 *  its title row and footer, and the well's padding. */
export const VIEWER_CHROME = { width: 2 * 32 + 2 * 6 + 2 * 24, height: 2 * 32 + 48 + 30 + 6 + 2 * 24 }

/** A quiet icon button in the title row and on the well. */
const ICON_BUTTON = 'flex h-7 w-7 shrink-0 items-center justify-center rounded-lg text-muted transition-colors hover:bg-hover-strong hover:text-primary disabled:pointer-events-none disabled:opacity-30'
/** The zoom controls in the footer. */
const FOOTER_BUTTON = 'flex h-5 min-w-5 items-center justify-center rounded px-1 text-muted transition-colors hover:bg-hover hover:text-primary disabled:opacity-30'

export function ScreenshotViewer({ port, workspaceId, screenshots, initialIndex, onClose, onSaved }: {
  port: ScreenshotPort
  workspaceId: string
  screenshots: RecentScreenshot[]
  initialIndex: number
  onClose: () => void
  onSaved: (screenshot: RecentScreenshot) => void
}) {
  const [index, setIndex] = useState(initialIndex)
  const [image, setImage] = useState<{ id: string; url: string; width: number; height: number } | null>(null)
  const [errorId, setErrorId] = useState<string | null>(null)
  const [zoom, setZoom] = useState<number | null>(null)
  const [viewport, setViewport] = useState({ width: window.innerWidth, height: window.innerHeight })
  const [drawingToolbarHost, setDrawingToolbarHost] = useState<HTMLDivElement | null>(null)
  const [direction, setDirection] = useState(1)
  const scrollRef = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    if (scrollRef.current) { scrollRef.current.scrollTop = 0; scrollRef.current.scrollLeft = 0 }
  }, [image?.id])
  const imageElementRef = useRef<HTMLDivElement>(null)
  const directionRef = useRef(direction)
  directionRef.current = direction
  const dialogRef = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const resize = () => setViewport({ width: window.innerWidth, height: window.innerHeight })
    window.addEventListener('resize', resize)
    const previous = document.activeElement
    dialogRef.current?.focus({ preventScroll: true })
    return () => {
      window.removeEventListener('resize', resize)
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus({ preventScroll: true })
    }
  }, [])
  const screenshot = screenshots[index]
  useEffect(() => {
    let active = true
    setErrorId(null)
    void port.read(screenshot.id).then(async url => {
      if (!active) return
      const decoded = new Image()
      decoded.src = url
      await decoded.decode()
      if (!active) return
      const previous = imageElementRef.current
      if (previous?.animate && !window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
        const animation = previous.animate([
          { opacity: 1, transform: 'translateX(0)' },
          { opacity: 0, transform: `translateX(${-directionRef.current * 28}px)` },
        ], { duration: 120, easing: 'ease-in', fill: 'forwards' })
        await animation.finished.catch(() => {})
        if (!active) { animation.cancel(); return }
      }
      setZoom(null)
      setImage({ id: screenshot.id, url, width: decoded.naturalWidth, height: decoded.naturalHeight })
    }).catch(() => {
      if (active) setErrorId(screenshot.id)
    })
    return () => {
      active = false
    }
  }, [port, screenshot.id, screenshot.filePath])

  const count = screenshots.length
  const step = useCallback((by: -1 | 1) => {
    setDirection(by)
    setIndex(current => (current + by + count) % count)
  }, [count])

  // A modal layer: Escape closes it first, and no action runs behind it.
  useEscapeLayer(onClose, true, { modal: true })
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (!['ArrowLeft', 'ArrowRight', 'Tab'].includes(event.key)) return
      if (isTextEntry(event.target) && (event.key === 'ArrowLeft' || event.key === 'ArrowRight')) return
      event.preventDefault()
      event.stopImmediatePropagation()
      if (event.key === 'Tab') {
        const buttons = Array.from(dialogRef.current?.querySelectorAll<HTMLElement>('button:not(:disabled), a[href]') ?? [])
        const current = buttons.indexOf(document.activeElement as HTMLElement)
        buttons[(current + (event.shiftKey ? -1 : 1) + buttons.length) % buttons.length]?.focus()
        return
      }
      step(event.key === 'ArrowLeft' ? -1 : 1)
    }
    document.addEventListener('keydown', onKey, true)
    return () => document.removeEventListener('keydown', onKey, true)
  }, [step])

  const room = { width: Math.max(80, viewport.width - VIEWER_CHROME.width), height: Math.max(80, viewport.height - VIEWER_CHROME.height) }
  const fit = image ? Math.min(1, room.width / image.width, room.height / image.height) : 1
  const scale = zoom ?? fit
  const name = screenshot.filePath.split(/[/\\]/).pop() ?? 'Screenshot'
  const several = screenshots.length > 1

  return createPortal(
    <div className={`modal-backdrop-in titlebar-no-drag fixed inset-0 z-[100000] ${BACKDROP}`} onClick={onClose}
      onPointerDown={event => event.stopPropagation()} onPointerMove={event => event.stopPropagation()}
      onMouseDown={event => event.stopPropagation()} onMouseMove={event => event.stopPropagation()}
      onWheel={event => event.stopPropagation()}>
      <div ref={dialogRef} role="dialog" aria-modal="true" aria-label="Screenshot preview" tabIndex={-1}
        className={`modal-card-in absolute inset-8 flex flex-col overflow-hidden outline-none ${CARD_SURFACE}`}
        onClick={event => event.stopPropagation()}>
        {/* The title row: what is shown, the drawing tools, then the actions. */}
        <div className="grid h-12 shrink-0 grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)] items-center gap-3 pl-4 pr-2.5">
          <div className="flex min-w-0 items-center gap-2">
            <ImageIcon size={15} className="shrink-0 text-muted" />
            <div className="min-w-0">
              <div className="flex items-center gap-1.5">
                <span className="truncate text-[13.5px] font-medium text-primary">{name}</span>
                {screenshot.annotated && <span className="inline-flex shrink-0 items-center gap-1 rounded px-1 text-[10.5px] font-medium leading-4 text-muted bg-[color-mix(in_srgb,var(--text-primary)_9%,transparent)]">
                  <Pencil size={9} />Annotated
                </span>}
              </div>
              <div className="truncate text-[11.5px] text-[color-mix(in_srgb,var(--text-muted)_85%,transparent)]" aria-live="polite">{index + 1} of {screenshots.length}</div>
            </div>
          </div>
          <div ref={setDrawingToolbarHost} className="flex justify-center" />
          <div className="flex items-center justify-end gap-0.5">
            {image?.id === screenshot.id && <Tooltip label="Download screenshot"><a href={image.url} download={name}
              aria-label="Download screenshot" className={ICON_BUTTON}><Download size={15} /></a></Tooltip>}
            <Tooltip label="Close" keys={ESCAPE_KEY}>
              <button type="button" aria-label="Close screenshot preview" className={ICON_BUTTON} onClick={onClose}><X size={15} /></button>
            </Tooltip>
          </div>
        </div>
        {/* The well: the image centred, the arrows at its sides. */}
        <div className="relative mx-1.5 min-h-0 flex-1 overflow-hidden rounded-md bg-surface-0">
          <div ref={scrollRef} className="h-full overflow-auto">
            <div className="grid min-h-full min-w-full w-max place-items-center p-6">
              {errorId === screenshot.id ? (
                <p role="alert" className="p-4 text-center text-[13px] text-muted">Could not load the original screenshot.</p>
              ) : image ? (
                <div ref={imageElementRef} key={image.id} className="screenshot-viewer-image-in relative" style={{ animationName: direction > 0 ? 'screenshot-slide-from-right' : 'screenshot-slide-from-left' }}>
                  <img src={image.url} alt={`Screenshot ${screenshots.findIndex(shot => shot.id === image.id) + 1} of ${screenshots.length}`}
                    onError={() => setErrorId(screenshot.id)} draggable={false}
                    style={{ width: image.width * scale, height: image.height * scale }}
                    className="block max-w-none rounded-md bar-outline" />
                  <ScreenshotDrawing key={image.id} id={image.id} url={image.url} width={image.width} height={image.height}
                    toolbarHost={drawingToolbarHost} onSave={dataUrl => saveAnnotatedScreenshot(workspaceId, screenshot, dataUrl)}
                    onSaved={saved => onSaved(saved)} />
                </div>
              ) : <LoadingState label="Loading screenshot" className="p-4 text-muted" />}
            </div>
          </div>
          {several && <>
            <Tooltip label="Previous screenshot" keys={PREVIOUS_KEY}>
              <button type="button" aria-label="Previous screenshot" onClick={() => step(-1)}
                className={`absolute left-2 top-1/2 -translate-y-1/2 bg-surface-1 bar-outline ${ICON_BUTTON}`}><ChevronLeft size={16} /></button>
            </Tooltip>
            <Tooltip label="Next screenshot" keys={NEXT_KEY}>
              <button type="button" aria-label="Next screenshot" onClick={() => step(1)}
                className={`absolute right-2 top-1/2 -translate-y-1/2 bg-surface-1 bar-outline ${ICON_BUTTON}`}><ChevronRight size={16} /></button>
            </Tooltip>
          </>}
        </div>
        <DialogFooter
          hints={[
            ...(several ? [{ keys: ['←', '→'], label: 'Previous / next' }] : []),
            { keys: ['Esc'], label: 'Close' },
          ]}
          footer={
            <span className="inline-flex items-center gap-0.5">
              <button type="button" aria-label="Zoom out" className={FOOTER_BUTTON} disabled={scale <= 0.05}
                onClick={() => setZoom(Math.max(0.05, scale / 1.2))}><Minus size={12} /></button>
              <Tooltip label="Fit to window">
                <button type="button" aria-label="Fit screenshot" onClick={() => setZoom(null)}
                  className={`${FOOTER_BUTTON} min-w-10 tabular-nums`}>{Math.round(scale * 100)}%</button>
              </Tooltip>
              <button type="button" aria-label="Zoom in" className={FOOTER_BUTTON} disabled={scale >= 4}
                onClick={() => setZoom(Math.min(4, scale * 1.2))}><Plus size={12} /></button>
            </span>
          }
        />
      </div>
    </div>,
    document.body,
  )
}
