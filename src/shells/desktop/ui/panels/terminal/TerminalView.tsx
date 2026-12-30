// The terminal view: an xterm bound to the session's PTY. The session owns the
// PTY and publishes its id; this view attaches to the terminal service's
// stream with `bindTerminal` (serialized screen, then live output, with flow
// control), and owns everything visual: the grid, render scale on a zoomed
// canvas, search, links, keymaps and OSC 52. The agent status line (warnings,
// changes, connected context) sits under the output, inside the panel.
//
// The xterm and its stream outlive the view for a while (parts/liveTerminal), so
// coming back to a workspace shows them as they are now.
//
// The xterm has the PTY's grid (parts/grid); while another screen holds it at
// another size, a cover takes the panel and the xterm shows small inside it.

import { ArrowDown, ArrowUp, X } from 'lucide-react'
import { useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react'
import { flushSync } from 'react-dom'
import { useWorkspace } from '../../kernel/rpc'
import { Button, ESCAPE_KEY, getActiveTheme, isMacKeyboard, LoadingState, panelMayTakeFocus, SearchField, subscribeTheme, IconButton } from '../../kernel/interaction'
import { clientUi } from '@kernel/interaction'
import { storedShortcut } from '@kernel/interaction/contract'
import type { TerminalBinding } from '@services/terminal/client'
import type { TerminalHolder } from '@services/terminal/contract'
import { clientStateFor, documentStoreFor } from '@client/document'
import { canvasGridOf } from '@panels/terminal/contract/grid'
import { useClientState, useDocument } from '../../client/document'
import { registerPanelPaste } from '../../client/host'
import { type PanelViewProps } from '../../client/host/views'
import { dropFilesInto } from '../../client/layout/drag'
import { isFileDrag } from '../../workspace/files'
import { focusPanel, onPanelShortcut, openClickedLink, panelCommandActionId } from '@client/host'
import { placementOf } from '@workspace/document/contract'
import type { TerminalOp, TerminalSnapshot } from '@panels/terminal/contract/types'
import { shouldAdjustTerminalCoords } from './parts/coordAdjust'
import { formatTerminalPaste } from './parts/drop'
import { snapRenderScale } from './parts/renderScale'
import { holdFocus } from './parts/holdFocus'
import { terminalOptions, terminalViewSettings, useTerminalOptions } from './parts/settings'
import { useTerminalGrid } from './parts/grid'
import { parkTerminal, takeTerminal, type LiveTerminal } from './parts/liveTerminal'
import { createTerminalXterm, type TerminalXterm } from './parts/xterm'
import { registerTerminalView } from './viewActions'
import { AgentStatusLine } from './AgentStatusLine'
import { HeldCover, PREVIEW_SCALE, type PreviewSlot } from './HeldCover'

// The find bar's own keys, in its field.
const NEXT_MATCH_KEY = storedShortcut('\r')
const PREVIOUS_MATCH_KEY = storedShortcut('\r', { shift: true })

/** How long a terminal may take before a spinner says so. */
const SPINNER_DELAY_MS = 200

const interacting = () => document.body.classList.contains('canvas-interacting')

export default function TerminalView({
  workspaceId,
  panelId,
  snapshot,
  send,
}: PanelViewProps<TerminalSnapshot, TerminalOp>) {
  const runtime = useWorkspace(workspaceId)
  const processProxy = runtime?.process ?? null
  const options = useTerminalOptions()
  const theme = useSyncExternalStore(subscribeTheme, getActiveTheme)
  const fitAreaRef = useRef<HTMLDivElement>(null)
  const containerRef = useRef<HTMLDivElement>(null)
  const renderBoxRef = useRef<HTMLDivElement>(null)
  const xtermRef = useRef<TerminalXterm | null>(null)
  const liveRef = useRef<LiveTerminal | null>(null)
  const bindingRef = useRef<TerminalBinding | null>(null)
  /** Says which grid this view would show (the grid, below). */
  const wantRef = useRef<() => void>(() => {})
  /** The device whose size the PTY has, while it is not this view's. */
  const [holder, setHolder] = useState<TerminalHolder | null>(null)
  const [slot, setSlot] = useState<PreviewSlot | null>(null)
  const snapshotRef = useRef(snapshot)
  snapshotRef.current = snapshot
  const [ready, setReady] = useState(false)
  /** The terminal has its size: before, nothing of it is shown. */
  const [settled, setSettled] = useState(false)
  const [showSearch, setShowSearch] = useState(false)
  const [query, setQuery] = useState('')
  const [retrying, setRetrying] = useState(false)

  const canvasId = useDocument(workspaceId, (doc) => {
    const placement = placementOf(doc, panelId)
    return placement?.kind === 'node' ? placement.dock.canvasId : null
  })
  const zoom = useClientState(workspaceId, (state) => (canvasId ? state.viewports[canvasId]?.zoom ?? 1 : 1))
  const record = useDocument(workspaceId, (doc) => doc.panels[panelId])

  // ---- The xterm: the panel's parked one, else a new one ----------------------
  // It and its stream are in place before the paint, so a parked terminal is
  // drawn as it is from the first frame.

  useLayoutEffect(() => {
    const renderBox = renderBoxRef.current
    if (!renderBox) return
    const live = takeTerminal(workspaceId, panelId, (bound) => {
      const writeClipboard = clientUi().writeClipboard
      return createTerminalXterm({
        options: terminalOptions(terminalViewSettings()),
        theme: getActiveTheme().terminal,
        isMac: isMacKeyboard(),
        links: {
          links: async (row, text) => {
            const at = bound()
            return at ? at.process.links({ id: at.ptyId, row, text }) : []
          },
          open: (target, external) => { void openClickedLink(workspaceId, target, { from: panelId, external }) },
        },
        ...(writeClipboard ? { clipboard: { writeText: (text: string) => writeClipboard(text) } } : {}),
      })
    })
    const { xterm } = live
    xterm.setOptions({ theme: getActiveTheme().terminal })
    xterm.open(renderBox)
    liveRef.current = live
    xtermRef.current = xterm
    const unregister = registerTerminalView(workspaceId, panelId, {
      resetRendering: () => xterm.resetRendering(),
    })
    const unregisterPaste = registerPanelPaste(workspaceId, panelId, (text) => {
      if (!bindingRef.current) return
      focusPanel(workspaceId, panelId)
      xterm.terminal.paste(text)
      xterm.terminal.focus()
    })
    const offTheme = subscribeTheme((theme) => xterm.setOptions({ theme: theme.terminal }))
    setReady(true)
    return () => {
      setReady(false)
      setSettled(false)
      offTheme()
      unregister()
      unregisterPaste()
      liveRef.current = null
      xtermRef.current = null
      parkTerminal(workspaceId, panelId, live)
    }
  }, [workspaceId, panelId])

  useLayoutEffect(() => { xtermRef.current?.setOptions(options) }, [options, ready])

  // ---- The byte stream: one binding per PTY -------------------------------

  const ptyId = snapshot?.ptyId ?? null
  useLayoutEffect(() => {
    const live = liveRef.current
    if (!ready || !live) return
    const { onSize } = grid.bindingOptions(live.xterm)
    setHolder(null)
    // Hidden at once: the terminal takes the size it will not keep right after,
    // and a frame may come before React renders. In this effect it renders first.
    let inEffect = true
    const onSettled = (is: boolean) => {
      if (is || inEffect) setSettled(is)
      else flushSync(() => setSettled(is))
    }
    const binding = live.bind(ptyId && processProxy ? { ptyId, process: processProxy } : null, onSize, setHolder, onSettled)
    inEffect = false
    if (!binding) return
    bindingRef.current = binding
    wantRef.current()
    return () => {
      if (bindingRef.current === binding) bindingRef.current = null
    }
    // `grid` is stable for the view's life.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ready, ptyId, processProxy])

  useEffect(() => {
    const area = containerRef.current
    const live = liveRef.current
    if (!ready || !area || !live || typeof IntersectionObserver === 'undefined') return
    const observer = new IntersectionObserver((entries) => live.setInView(entries[entries.length - 1]!.isIntersecting))
    observer.observe(area)
    return () => observer.disconnect()
  }, [ready])

  // ---- Focus ----------------------------------------------------------------

  // Every focus call on this panel (becoming focused, or re-focused from its
  // tab or node while already focused: a new focus epoch) takes DOM focus and
  // holds it past the click that asked for it, while `panelMayTakeFocus`
  // (a menu or dialog that click opened keeps its focus).
  useEffect(() => {
    const store = clientStateFor(workspaceId)
    if (!ready || !store) return
    const owns = () => store.getSnapshot().focusedPanelId === panelId && panelMayTakeFocus()
    const textarea = () => xtermRef.current?.terminal.textarea ?? xtermRef.current?.terminal.element
    let stop: (() => void) | null = null
    const run = () => {
      stop?.()
      stop = holdFocus(textarea, owns)
    }
    let epoch = store.getSnapshot().focusEpoch
    if (owns()) run()
    const off = store.subscribe(() => {
      const { focusEpoch } = store.getSnapshot()
      if (focusEpoch === epoch) return
      epoch = focusEpoch
      if (owns()) run()
      else { stop?.(); stop = null }
    })
    return () => { off(); stop?.() }
  }, [workspaceId, panelId, ready, ptyId])

  // ---- Crisp glyphs on a zoomed canvas ---------------------------------------
  // The canvas scales the view with CSS, which upscales xterm's glyph atlas.
  // Once the zoom settles on a higher step, render at base font x step and
  // counter-scale the render box by the measured cell ratio, so the grid
  // (and the PTY size) stays the same while glyphs come from a sharper atlas.

  const [renderScale, setRenderScale] = useState(() => snapRenderScale(zoom))
  const [cellScale, setCellScale] = useState({ w: 1, h: 1 })

  useEffect(() => {
    const target = snapRenderScale(zoom)
    if (target === renderScale) return
    let raf = requestAnimationFrame(() => {
      raf = requestAnimationFrame(() => setRenderScale(target))
    })
    return () => cancelAnimationFrame(raf)
  }, [zoom, renderScale])

  // Before the paint: a terminal that comes back is sharp from the first frame.
  useLayoutEffect(() => {
    const xterm = xtermRef.current
    const renderBox = renderBoxRef.current
    if (!ready || !xterm || !renderBox || renderBox.offsetParent === null) return
    const atBottom = xterm.isAtBottom()
    // The base cell is measured now, at the base font, never cached: the
    // first cell xterm measures can be the fallback font's, and a ratio
    // against it fits the PTY to fewer columns on a zoomed canvas (a resize
    // under a running TUI). xterm's cells are exact and current right after
    // a font change; the screen element's DOM size lags and is rounded.
    xterm.setOptions({ fontSize: options.fontSize })
    const base = xterm.cell()
    if (renderScale !== 1) xterm.setOptions({ fontSize: options.fontSize * renderScale })
    const cell = xterm.cell()
    if (!base || !cell) return
    const next = { w: cell.width / base.width, h: cell.height / base.height }
    if (next.w > 0.5 && next.w < 3 && next.h > 0.5 && next.h < 3) setCellScale(next)
    if (atBottom) xterm.terminal.scrollToBottom()
  }, [ready, renderScale, options.fontSize])

  // The WebGL canvas comes up blank after the compositor re-rasterizes a
  // zoomed layer; repaint once the zoom settles.
  useEffect(() => {
    let raf = requestAnimationFrame(() => {
      raf = requestAnimationFrame(() => {
        const xterm = xtermRef.current
        if (!xterm || renderBoxRef.current?.offsetParent === null) return
        try { xterm.terminal.refresh(0, xterm.terminal.rows - 1) } catch { /* mid-dispose */ }
      })
    })
    return () => cancelAnimationFrame(raf)
  }, [zoom])

  // ---- The grid ----------------------------------------------------------------
  // The xterm has the PTY's grid; the view says which it would show
  // (parts/grid). Another screen's grid is scaled or letterboxed into the panel.

  const grid = useTerminalGrid({
    ready,
    container: containerRef,
    fitArea: fitAreaRef,
    xterm: xtermRef,
    binding: bindingRef,
    canvas: () => {
      const doc = documentStoreFor(workspaceId)?.getSnapshot()
      return doc ? canvasGridOf(doc, panelId) : null
    },
    cellScale,
    busy: interacting,
    font: options,
  })
  wantRef.current = grid.want
  // Nothing typed here reaches a program laid out for another screen.
  useEffect(() => {
    const terminal = xtermRef.current?.terminal
    if (terminal) terminal.options.disableStdin = holder !== null
  }, [holder, ready])
  const useHere = () => {
    bindingRef.current?.take()
    xtermRef.current?.terminal.focus()
  }
  const scaleX = (grid.layout?.scaleX ?? 1) / cellScale.w
  const scaleY = (grid.layout?.scaleY ?? 1) / cellScale.h
  // Held, the render box has the PTY's grid and sits in the cover's slot.
  const heldBox = holder ? xtermRef.current?.gridBox() ?? null : null
  const preview = heldBox && slot
  const box = heldBox ?? grid.layout
  // The last row with something on it, which a cut-off preview keeps in view.
  const [lastRow, setLastRow] = useState(0)
  useEffect(() => {
    const terminal = xtermRef.current?.terminal
    if (!holder || !terminal) return
    const find = () => {
      const buffer = terminal.buffer.active
      let row = terminal.rows - 1
      while (row > buffer.cursorY && !buffer.getLine(buffer.viewportY + row)?.translateToString(true)) row--
      setLastRow(row)
    }
    find()
    const render = terminal.onRender(find)
    return () => render.dispose()
  }, [holder, ready])
  /** The held render box in the slot: scaled, moved up to the last row and
   *  clipped to the slot. */
  const small = () => {
    const x = PREVIEW_SCALE / cellScale.w
    const y = PREVIEW_SCALE / cellScale.h
    const height = heldBox!.height * y
    const rows = xtermRef.current!.terminal.rows
    const up = Math.max(0, Math.min((lastRow + 1) / rows * height, height) - slot!.height)
    const right = Math.max(0, heldBox!.width - slot!.width / x)
    const bottom = Math.max(0, heldBox!.height - (up + slot!.height) / y)
    return {
      top: slot!.top - up,
      left: slot!.left,
      transform: `scale(${x}, ${y})`,
      clipPath: `inset(${up / y}px ${right}px ${bottom}px 0)`,
      // Above the cover, which else hides it.
      zIndex: 41,
      pointerEvents: 'none' as const,
    }
  }

  // ---- Pointer coordinates ------------------------------------------------------
  // xterm hit-tests in DOM space but reads offsets from a rect the canvas zoom
  // and the grid scale transform: convert pointer coordinates back before
  // xterm sees them.
  useEffect(() => {
    const container = containerRef.current
    if (!container) return
    const adjust = (event: MouseEvent) => {
      const effectiveX = zoom * scaleX
      const effectiveY = zoom * scaleY
      const effective = Math.abs(effectiveX - 1) >= Math.abs(effectiveY - 1) ? effectiveX : effectiveY
      if (!shouldAdjustTerminalCoords(event.type, event.button, interacting(), effective, event.buttons)) return
      const screen = container.querySelector('.xterm-screen') as HTMLElement | null
      if (!screen) return
      const rect = screen.getBoundingClientRect()
      Object.defineProperty(event, 'clientX', { value: rect.left + (event.clientX - rect.left) / effectiveX, configurable: true })
      Object.defineProperty(event, 'clientY', { value: rect.top + (event.clientY - rect.top) / effectiveY, configurable: true })
    }
    const types = ['mousedown', 'mousemove', 'mouseup'] as const
    for (const type of types) container.addEventListener(type, adjust, { capture: true })
    return () => { for (const type of types) container.removeEventListener(type, adjust, { capture: true }) }
  }, [zoom, scaleX, scaleY])

  // ---- Search -----------------------------------------------------------------

  const find = useCallback((value: string, direction: 'next' | 'previous' = 'next') => {
    const search = xtermRef.current?.search
    if (!search) return
    if (!value) search.clearDecorations()
    else if (direction === 'next') search.findNext(value)
    else search.findPrevious(value)
  }, [])

  const closeSearch = useCallback(() => {
    setShowSearch(false)
    setQuery('')
    find('')
    xtermRef.current?.terminal.focus()
  }, [find])

  // Find is the type's `find` command (its key is a binding).
  useEffect(() => onPanelShortcut((ws, id, action) => {
    if (ws !== workspaceId || id !== panelId || action !== panelCommandActionId('terminal', 'find')) return false
    setShowSearch(true)
    return true
  }), [workspaceId, panelId])

  const onKeyDown = useCallback((event: React.KeyboardEvent) => {
    if (event.key === 'Escape' && showSearch) closeSearch()
  }, [showSearch, closeSearch])

  // ---- Drop ---------------------------------------------------------------------

  const onDragOver = useCallback((event: React.DragEvent) => {
    if (!isFileDrag(event.nativeEvent)) return
    // Keep the app's background handler from refusing the drop.
    event.stopPropagation()
    event.preventDefault()
    event.dataTransfer.dropEffect = 'copy'
  }, [])

  // Pastes the dropped files' paths; files of another workspace or the OS
  // are copied into this checkout's `.cate/tmp` first.
  const onDrop = useCallback((event: React.DragEvent) => {
    const dropped = dropFilesInto({ workspaceId, near: snapshotRef.current?.cwd ?? undefined }, event.dataTransfer)
    if (!dropped) return
    event.preventDefault()
    event.stopPropagation()
    void dropped.then(({ paths, location }) => {
      if (paths.length === 0) return
      xtermRef.current?.terminal.paste(formatTerminalPaste(paths.map((path) => (location?.path === path ? { path, line: location.line } : { path }))))
    }, (error) => clientUi().showError(`Could not drop the files: ${error instanceof Error ? error.message : String(error)}`))
  }, [workspaceId])

  // ---- Failure ------------------------------------------------------------------

  const retry = useCallback(() => {
    if (retrying) return
    setRetrying(true)
    send({ kind: 'restart' }).catch(() => { /* the snapshot shows the new failure */ }).finally(() => setRetrying(false))
  }, [retrying, send])

  const failed = snapshot?.status === 'failed'

  // ---- Waiting for the PTY, or for its size ----------------------------------
  // A short wait shows no spinner, which would only flash.

  const starting = snapshot?.status === 'starting'
  const waiting = starting || (!settled && !!ptyId && !failed)
  const [slow, setSlow] = useState(false)
  useEffect(() => {
    if (!waiting) return
    const timer = setTimeout(() => setSlow(true), SPINNER_DELAY_MS)
    return () => {
      clearTimeout(timer)
      setSlow(false)
    }
  }, [waiting])
  const spinning = waiting && slow
  const visible = settled && !spinning
  // Fades in after a frame without it; one that is there from the first frame
  // (a parked terminal) does not.
  const [fades, setFades] = useState(false)
  useEffect(() => {
    if (visible || fades) return
    const raf = requestAnimationFrame(() => setFades(true))
    return () => cancelAnimationFrame(raf)
  }, [visible, fades])

  return (
    <div className="relative w-full h-full flex flex-col" onKeyDown={onKeyDown}>
      {showSearch && (
        <div className="flex items-center gap-1 px-2 py-1 bg-surface-3 border-b border-subtle shrink-0">
          <SearchField
            autoFocus
            clearOnEscape={false}
            value={query}
            onValueChange={(value) => {
              setQuery(value)
              find(value)
            }}
            onKeyDown={(event) => {
              if (event.key === 'Enter') find(query, event.shiftKey ? 'previous' : 'next')
              if (event.key === 'Escape') closeSearch()
            }}
            placeholder="Search terminal..."
            containerClassName="flex-1 min-w-0"
          />
          <IconButton label="Previous match" keys={PREVIOUS_MATCH_KEY} size={24} onClick={() => find(query, 'previous')}><ArrowUp size={13} /></IconButton>
          <IconButton label="Next match" keys={NEXT_MATCH_KEY} size={24} onClick={() => find(query, 'next')}><ArrowDown size={13} /></IconButton>
          <IconButton label="Close search" tooltip="Close" keys={ESCAPE_KEY} size={24} onClick={closeSearch}><X size={13} /></IconButton>
        </div>
      )}
      <div ref={fitAreaRef} className="flex min-h-0 flex-1 flex-col">
        <div
          ref={containerRef}
          className="flex-1 relative min-h-0 overflow-hidden"
          // Cover the whole panel while xterm still has its initial grid, and
          // any space left around a fitted or shared PTY grid.
          style={{ backgroundColor: theme.terminal.background }}
          data-filedrop="terminal"
          data-filedrop-label="Drop to paste path"
          onDragOver={onDragOver}
          onDrop={onDrop}
        >
          <div
            ref={renderBoxRef}
            data-terminal-render-box={panelId}
            // Comes with the cover's card.
            className={preview ? 'soft-fade-in' : undefined}
            style={{
              position: 'absolute',
              top: 0,
              left: 0,
              width: box ? `${box.width}px` : `${100 * cellScale.w}%`,
              height: box ? `${box.height}px` : `${100 * cellScale.h}%`,
              // Per axis: width and height round independently.
              transform: `scale(${scaleX}, ${scaleY})`,
              transformOrigin: '0 0',
              // Not `visibility`: a hidden terminal cannot take focus.
              opacity: visible ? 1 : 0,
              // Gone at once: what it shows is about to change.
              transition: visible && fades ? 'opacity 150ms ease-out' : undefined,
              ['--cell-scale' as string]: String(cellScale.w),
              ...(preview ? small() : {}),
            }}
          />
          {holder !== null && (
            <HeldCover
              workspaceId={workspaceId}
              panelId={panelId}
              holder={holder}
              natural={heldBox && { width: heldBox.width / cellScale.w, height: heldBox.height / cellScale.h }}
              background={theme.terminal.background ?? 'var(--surface-0)'}
              onSlot={setSlot}
              onUse={useHere}
            />
          )}
          {spinning && <LoadingState size={14} label={starting ? 'Starting terminal' : null} className="absolute inset-0 text-xs soft-fade-in" />}
          {failed && (
            <div className="absolute inset-0 z-50 flex items-center justify-center bg-surface-1/85 backdrop-blur-sm">
              <div className="max-w-md mx-6 rounded-lg border border-subtle bg-surface-3 p-4 text-center">
                <div className="text-[13px] font-semibold text-primary mb-1">Failed to start terminal</div>
                <div className="text-[12px] text-secondary mb-3 break-words whitespace-pre-wrap leading-snug">{snapshot?.error}</div>
                <Button variant="primary" onClick={retry} loading={retrying} loadingLabel="Restarting">
                  Retry
                </Button>
              </div>
            </div>
          )}
        </div>
        {record && <AgentStatusLine workspaceId={workspaceId} panel={record} />}
      </div>
    </div>
  )
}

