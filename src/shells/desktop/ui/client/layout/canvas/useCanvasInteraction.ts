// Canvas pan and zoom: Cmd/Ctrl+wheel and pinch zoom at the cursor, a mouse
// wheel zooms and a trackpad scroll pans (over empty canvas or an unfocused
// node), right or middle drag pans with inertia, and a left drag on empty
// canvas draws the selection marquee.

import { useCallback, useEffect, useRef, useState } from 'react'
import { documentStoreFor } from '@client/document'
import { areaAt, viewToCanvas, type Point } from '@workspace/canvas/contract'
import type { CanvasViewStore } from './store'
import { canvasDrag } from './ports'
import { focusedNodeId as focusedNodeIdOf, thingsInWindow } from './selection'
import { clampZoom } from './constants'
import { isMouseWheel, type WheelLike } from './parts/wheelIntent'
import { acquireBodyClass, releaseBodyClass } from '../drag'
import { zoomEaseForElapsed } from './parts/zoomAnimation'
import { useCanvasUi } from './uiState'
import { CANVAS_ITEM_MENU, useItemGesture } from './items/gesture'

// How many pixels the mouse must move before a right-click becomes a drag
const RIGHT_CLICK_DRAG_THRESHOLD = 4

// Fraction of the current zoom that one physical mouse-wheel notch changes it
// by (before the zoom-speed multiplier). Proportional so a notch feels the same
// at any zoom level; a discrete notch can't use the delta-proportional path the
// trackpad pinch uses.
const MOUSE_WHEEL_ZOOM_FACTOR = 0.15
const FRAME_MS_60HZ = 1000 / 60
const WHEEL_PAN_QUIET_MS = 150

// CSS cursor for the canvas when idle (not actively panning), per active tool.
function idleCursorForTool(): string {
  return useCanvasUi.getState().activeTool === 'hand' ? 'grab' : ''
}

interface CanvasContextMenuState {
  x: number       // screen X for the menu
  y: number       // screen Y for the menu
  canvasPoint: Point  // canvas-space coords where new panels should be created
}

interface CanvasInteractionHandlers {
  handleWheel: (e: React.WheelEvent<HTMLDivElement>) => void
  handleMouseDown: (e: React.MouseEvent<HTMLDivElement>) => void
  handleMouseMove: (e: React.MouseEvent<HTMLDivElement>) => void
  handleMouseUp: (e: React.MouseEvent<HTMLDivElement>) => void
  handleContextMenu: (e: React.MouseEvent<HTMLDivElement>) => void
  canvasContextMenu: CanvasContextMenuState | null
  closeCanvasContextMenu: () => void
}

export function useCanvasInteraction(
  canvasRef: React.RefObject<HTMLDivElement | null>,
  canvasStoreApi: CanvasViewStore,
): CanvasInteractionHandlers {
  const isPanning = useRef(false)
  const lastPanPos = useRef<{ x: number; y: number } | null>(null)
  const panButton = useRef<number | null>(null)

  // Right-click drag detection
  const rightClickStart = useRef<{ x: number; y: number } | null>(null)
  const rightClickDidDrag = useRef(false)

  // Momentum/inertia panning: circular buffer avoids shift() on every mousemove
  const velocityBuffer = useRef<Array<{ dx: number; dy: number; time: number }>>(new Array(5))
  const velocityIndex = useRef(0)
  const velocityCount = useRef(0)
  const cancelInertia = useRef<(() => void) | null>(null)

  // Smooth zoom refs
  const targetZoom = useRef<number | null>(null)
  const zoomRafId = useRef<number>(0)
  const lastZoomFrameAt = useRef<number | null>(null)
  const zoomInteractionActive = useRef(false)
  const cursorViewPoint = useRef<{ x: number; y: number }>({ x: 0, y: 0 })

  const dragPanRaf = useRef(0)
  const dragPanDelta = useRef({ x: 0, y: 0 })
  const flushDragPan = useCallback(() => {
    dragPanRaf.current = 0
    const delta = dragPanDelta.current
    dragPanDelta.current = { x: 0, y: 0 }
    if (!delta.x && !delta.y) return
    const { viewportOffset, setViewportOffset } = canvasStoreApi.getState()
    setViewportOffset({ x: viewportOffset.x + delta.x, y: viewportOffset.y + delta.y })
  }, [canvasStoreApi])

  // Wheel-pan throttle refs
  const panRafId = useRef<number>(0)
  const pendingPanDelta = useRef<{ x: number; y: number }>({ x: 0, y: 0 })
  // Wheel-pan canvas-interacting class management
  // We add the class when a wheel pan starts and remove it after the wheel goes quiet.
  const wheelPanActive = useRef(false)
  const lastWheelPanAt = useRef(0)
  const wheelPanEndTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const cancelMarqueeRef = useRef<(() => void) | null>(null)

  useEffect(() => {
    return () => cancelMarqueeRef.current?.()
  }, [])

  const [canvasContextMenu, setCanvasContextMenu] =
    useState<CanvasContextMenuState | null>(null)

  const closeCanvasContextMenu = useCallback(() => {
    setCanvasContextMenu(null)
  }, [])

  // Helper: fully stop any in-flight zoom/pan animations and reset interaction
  // refs. Called on unmount AND when a dock-drag begins, so canvas state can't
  // continue mutating while the user is repositioning a panel via docking.
  const cancelGestures = useCallback(() => {
    if (cancelInertia.current) {
      cancelInertia.current()
      cancelInertia.current = null
    }
    if (zoomRafId.current) {
      cancelAnimationFrame(zoomRafId.current)
      zoomRafId.current = 0
    }
    targetZoom.current = null
    lastZoomFrameAt.current = null
    if (zoomInteractionActive.current) {
      releaseBodyClass('canvas-zooming')
      zoomInteractionActive.current = false
    }
    if (panRafId.current) {
      cancelAnimationFrame(panRafId.current)
      panRafId.current = 0
    }
    pendingPanDelta.current = { x: 0, y: 0 }
    if (wheelPanEndTimer.current) {
      clearTimeout(wheelPanEndTimer.current)
      wheelPanEndTimer.current = null
    }
    if (wheelPanActive.current) {
      releaseBodyClass('canvas-interacting')
      wheelPanActive.current = false
    }
    if (dragPanRaf.current) cancelAnimationFrame(dragPanRaf.current)
    dragPanRaf.current = 0
    dragPanDelta.current = { x: 0, y: 0 }
  }, [])

  // Unmounting hides the canvas. Its store keeps any camera destination.
  useEffect(() => cancelGestures, [cancelGestures])

  const cancelAllAnimations = useCallback(() => {
    cancelGestures()
    canvasStoreApi.getState().stopCamera()
  }, [cancelGestures, canvasStoreApi])

  // When a dock-aware drag begins, immediately stop any zoom/pan momentum so
  // the canvas isn't simultaneously moving + the user is dragging a tab.
  // Subscribed on the store so the rAF/timer state is killed at the moment
  // `isDragging` transitions to true, not on a re-render.
  useEffect(() => {
    const port = canvasDrag()
    let prev = port.getState().dragging
    return port.subscribe(() => {
      const dragging = port.getState().dragging
      if (dragging && !prev) cancelAllAnimations()
      prev = dragging
    })
  }, [cancelAllAnimations])

  // ---------------------------------------------------------------------------
  // Smooth zoom animation: interpolates zoomLevel toward targetZoom each frame
  // ---------------------------------------------------------------------------

  const smoothZoomTick = useCallback((now: number) => {
    if (targetZoom.current === null) return

    const state = canvasStoreApi.getState()
    const current = state.zoomLevel
    const target = targetZoom.current

    const diff = target - current
    if (Math.abs(diff) < 0.001) {
      // Close enough: snap to target
      const canvasPoint = viewToCanvas(cursorViewPoint.current, current, state.viewportOffset)
      canvasStoreApi.getState().setZoomAndOffset(target, {
        x: cursorViewPoint.current.x - canvasPoint.x * target,
        y: cursorViewPoint.current.y - canvasPoint.y * target,
      })
      targetZoom.current = null
      zoomRafId.current = 0
      lastZoomFrameAt.current = null
      if (zoomInteractionActive.current) {
        releaseBodyClass('canvas-zooming')
        zoomInteractionActive.current = false
      }
      return
    }

    // Preserve the 60 Hz feel while advancing by elapsed time. A busy browser
    // guest can make Chromium skip compositor frames; a fixed per-frame lerp
    // would then make the zoom itself take longer and feel sticky.
    const previousAt = lastZoomFrameAt.current ?? now - FRAME_MS_60HZ
    const elapsedMs = Math.max(0, now - previousAt)
    lastZoomFrameAt.current = now
    const ease = zoomEaseForElapsed(elapsedMs)
    const newZoom = current + diff * ease
    const canvasPoint = viewToCanvas(cursorViewPoint.current, current, state.viewportOffset)
    canvasStoreApi.getState().setZoomAndOffset(newZoom, {
      x: cursorViewPoint.current.x - canvasPoint.x * newZoom,
      y: cursorViewPoint.current.y - canvasPoint.y * newZoom,
    })

    zoomRafId.current = requestAnimationFrame(smoothZoomTick)
  }, [])

  // ---------------------------------------------------------------------------
  // Wheel zoom: anchored at the cursor. Called for explicit zoom intent
  // (Cmd/Ctrl+scroll, trackpad pinch) and for plain physical mouse-wheel notches
  // over empty canvas / unfocused panels.
  // ---------------------------------------------------------------------------

  const applyWheelZoom = useCallback(
    (e: React.WheelEvent<HTMLDivElement>, mouse: boolean) => {
      e.preventDefault()
      e.stopPropagation()

      // A zoom gesture ends any inertia and camera move
      if (cancelInertia.current) {
        cancelInertia.current()
        cancelInertia.current = null
      }
      canvasStoreApi.getState().stopCamera()

      const rect = canvasRef.current?.getBoundingClientRect()
      if (!rect) return

      // Anchor the zoom at the cursor
      cursorViewPoint.current = {
        x: e.clientX - rect.left,
        y: e.clientY - rect.top,
      }

      const { zoomLevel } = canvasStoreApi.getState()
      // Accumulate from the in-flight target (or live zoom if idle) so rapid
      // input keeps building toward a single smooth destination.
      const base = targetZoom.current ?? zoomLevel
      const next = mouse
        // Discrete notch: proportional step so it feels consistent at any zoom.
        ? base * (1 + Math.sign(-e.deltaY) * MOUSE_WHEEL_ZOOM_FACTOR)
        // Continuous gesture (pinch / Cmd+trackpad-scroll): delta-proportional.
        : base + -e.deltaY * 0.01

      targetZoom.current = clampZoom(next)

      if (!zoomRafId.current) {
        if (!zoomInteractionActive.current) {
          acquireBodyClass('canvas-zooming', 'canvas-wheel-zoom')
          zoomInteractionActive.current = true
        }
        lastZoomFrameAt.current = performance.now()
        zoomRafId.current = requestAnimationFrame(smoothZoomTick)
      }
    },
    [canvasRef, smoothZoomTick],
  )

  // ---------------------------------------------------------------------------
  // Wheel: zoom (Cmd/Ctrl, pinch, or mouse-wheel) vs pan (trackpad two-finger).
  // ---------------------------------------------------------------------------

  const handleWheel = useCallback(
    (e: React.WheelEvent<HTMLDivElement>) => {
      // When a dock-drag is active, swallow wheel input. Trackpad gestures
      // commonly fire alongside a mouse drag and would otherwise zoom/pan the
      // canvas mid-drag, causing the ghost to misalign and the drop to land
      // far from the cursor.
      if (canvasDrag().getState().dragging) {
        e.preventDefault()
        return
      }
      // While a marquee selection is in progress, swallow wheel input. The
      // marquee is anchored in canvas-space; letting the wheel pan/zoom the
      // world mid-drag would shift the box off the cursor. An item being moved
      // follows the pointer the same way.
      if (canvasStoreApi.getState().marquee || useItemGesture.getState().moving) {
        e.preventDefault()
        return
      }
      const target = e.target as HTMLElement
      // `handleWheel` is wired via a native `wheel` listener in Canvas.tsx (cast
      // to React's type), so `e` carries Chromium's `wheelDeltaY` at runtime.
      const mouse = isMouseWheel(e as unknown as WheelLike)

      // --- Explicit zoom intent: trackpad pinch (ctrlKey) or Cmd+scroll ---
      // Handled FIRST so it zooms the canvas no matter what's under the cursor -
      // a focused editor, terminal, or browser panel included. macOS delivers a
      // trackpad pinch as a wheel event with ctrlKey set, so this one rule covers
      // both the pinch gesture and the explicit Cmd/Ctrl+scroll.
      if (e.metaKey || e.ctrlKey) {
        applyWheelZoom(e, mouse)
        return
      }

      if (target.closest('[data-panel-references]') && (e.deltaX !== 0 || e.shiftKey)) return

      // --- Plain scroll over a FOCUSED panel: let it scroll its own content ---
      // A scroll over the focused panel scrolls that panel (code in an editor,
      // scrollback in a terminal, the page in a browser): for both a trackpad
      // two-finger scroll and a physical mouse wheel. Only a scroll outside the
      // focused panel (empty canvas, or an unfocused panel) pans/zooms the
      // canvas, so the rule is simply: inside focus → scroll, outside focus →
      // pan (trackpad) / zoom (mouse). Zooming the focused panel's surroundings
      // still needs the explicit Cmd/Ctrl modifier / pinch handled above.

      // Browser panels (webview) route their own wheel via Electron's
      // cross-process input; the passive:false capture listener interferes with
      // that routing, so bail out for any plain wheel over a focused webview.
      if (target.tagName === 'WEBVIEW') {
        const nodeEl = target.closest('[data-node-id]')
        const nodeId = nodeEl?.getAttribute('data-node-id')
        const focusedNodeId = focusedNodeIdOf(canvasStoreApi.getState())
        if (nodeId && nodeId === focusedNodeId) {
          return
        }
      }

      const panelContent = target.closest?.('[data-panel-content]')
      if (panelContent) {
        const nodeEl = panelContent.closest('[data-node-id]')
        const nodeId = nodeEl?.getAttribute('data-node-id')
        const focusedNodeId = focusedNodeIdOf(canvasStoreApi.getState())
        if (nodeId && nodeId === focusedNodeId) {
          const isHorizontal = Math.abs(e.deltaX) > Math.abs(e.deltaY)
          if (!isHorizontal) {
            return // Vertical scroll: focused panel handles it (scroll inside)
          }
          // Check if any element between target and panel boundary can scroll horizontally
          let el: HTMLElement | null = target
          while (el && el !== panelContent) {
            if (el.scrollWidth > el.clientWidth) {
              return // Panel has horizontal scroll: let it handle it
            }
            el = el.parentElement
          }
          // No horizontal scrollability: fall through to canvas pan/zoom
        }
      }

      // --- Scroll over empty canvas / unfocused panel: tool decides ---
      // Select (click) tool: a physical mouse wheel zooms (Miro-style), while a
      // trackpad two-finger scroll pans: matching the wheelIntent contract and
      // restoring the v1.1.1 trackpad feel. A trackpad pinch still zooms via the
      // ctrlKey path handled above. Hand (drag) tool always pans (falls through).
      if (useCanvasUi.getState().activeTool !== 'hand' && mouse) {
        applyWheelZoom(e, mouse)
        return
      }

      // --- Scroll pans the canvas (hand tool, or select-tool trackpad scroll) ---
      // preventDefault stops the panel under the cursor from also scrolling
      // natively: in the hand tool every panel is pointer-events:none so it never
      // mattered, but the select-tool trackpad-pan path leaves panels live, and a
      // competing native scroll makes the wheel target flap between panel and
      // canvas: the pan stutters over a panel while it's smooth over empty
      // canvas. (passive:false on the listener makes preventDefault honored.)
      // Apply canvas-interacting so iframes/webviews/monaco/xterm don't eat
      // hit-testing while panning; remove it ~150ms after the wheel goes quiet.
      e.preventDefault()
      e.stopPropagation()
      const now = performance.now()
      const startingPan = !wheelPanActive.current || now - lastWheelPanAt.current >= WHEEL_PAN_QUIET_MS
      lastWheelPanAt.current = now
      // Input can run before an overdue quiet timer or rAF after backgrounding.
      // A new gesture must not inherit the old frame's pending movement.
      if (startingPan) {
        pendingPanDelta.current.x = 0
        pendingPanDelta.current.y = 0
        if (wheelPanActive.current) {
          wheelPanActive.current = false
          releaseBodyClass('canvas-interacting')
        }
      }
      if (!wheelPanActive.current) {
        wheelPanActive.current = true
        acquireBodyClass('canvas-interacting', 'canvas-wheel-pan')
      }
      if (wheelPanEndTimer.current) clearTimeout(wheelPanEndTimer.current)
      wheelPanEndTimer.current = setTimeout(() => {
        wheelPanEndTimer.current = null
        wheelPanActive.current = false
        releaseBodyClass('canvas-interacting')
      }, WHEEL_PAN_QUIET_MS)

      pendingPanDelta.current.x += e.deltaX
      pendingPanDelta.current.y += e.deltaY
      const flushPan = () => {
        panRafId.current = 0
        const dx = pendingPanDelta.current.x
        const dy = pendingPanDelta.current.y
        pendingPanDelta.current.x = 0
        pendingPanDelta.current.y = 0
        const { viewportOffset: vo, setViewportOffset: setVO } = canvasStoreApi.getState()
        setVO({ x: vo.x - dx, y: vo.y - dy })
      }
      // The first input after idle/activation must not wait for a new rAF.
      // Subsequent deltas still coalesce to one write per frame.
      if (startingPan) {
        if (panRafId.current) cancelAnimationFrame(panRafId.current)
        flushPan()
      } else if (!panRafId.current) {
        panRafId.current = requestAnimationFrame(flushPan)
      }
    },
    [applyWheelZoom, canvasStoreApi],
  )

  // ---------------------------------------------------------------------------
  // Mouse: right-click drag for panning, left-click on background to unfocus
  // ---------------------------------------------------------------------------

  // Shared prologue for every pan-drag origin (right/middle button, hand-tool
  // left button). Cancels inertia and arms the panning refs/cursor; the caller
  // owns any button-specific bookkeeping (context menu, velocity) and the
  // preventDefault/return flow.
  const startPanDrag = useCallback(
    (button: number, clientX: number, clientY: number) => {
      cancelAllAnimations()
      // A second pan press while one is already running (right button then
      // middle, or a nested canvas whose mousedown also bubbles to its parent
      // canvas) must not take a SECOND reference: endPanDrag is idempotent and
      // releases exactly once, so the extra reference would strand the lock for
      // the rest of the session. Re-aim the existing pan instead.
      if (isPanning.current) {
        panButton.current = button
        lastPanPos.current = { x: clientX, y: clientY }
        return
      }
      isPanning.current = true
      panButton.current = button
      lastPanPos.current = { x: clientX, y: clientY }
      if (canvasRef.current) {
        canvasRef.current.style.cursor = 'grabbing'
      }
      acquireBodyClass('canvas-interacting', 'canvas-pan-drag')
    },
    [canvasRef, cancelAllAnimations],
  )

  // Tear down an in-flight pan: clear the panning refs, the grabbing cursor, and
  // the refcounted body class. Idempotent: safe to call when no pan is active
  // (so the window-level mouseup/blur cleanup below can fire unconditionally).
  const endPanDrag = useCallback(() => {
    if (!isPanning.current) return
    if (dragPanRaf.current) cancelAnimationFrame(dragPanRaf.current)
    flushDragPan()
    isPanning.current = false
    panButton.current = null
    lastPanPos.current = null
    rightClickStart.current = null
    if (canvasRef.current) {
      canvasRef.current.style.cursor = idleCursorForTool()
    }
    releaseBodyClass('canvas-interacting')
  }, [canvasRef, flushDragPan])

  // A pan can begin inside the canvas div but the mouse can be released OUTSIDE
  // it (over a panel, the sidebar, or off-window). The element-scoped
  // handleMouseUp never fires there, so without a window-level fallback the pan
  // sticks: isPanning stays true, the grabbing cursor and body class linger, and
  // the next click pans instead of selecting. A window blur (Cmd+Tab) has the
  // same hazard. Both clear the pan via the idempotent endPanDrag.
  useEffect(() => {
    const onWindowMouseUp = () => endPanDrag()
    const onWindowBlur = () => {
      endPanDrag()
      // A paused wheel/zoom frame must not resume behind the next gesture.
      // Reset the wheel-active ref together with its body-class ownership.
      cancelAllAnimations()
    }
    window.addEventListener('mouseup', onWindowMouseUp)
    window.addEventListener('blur', onWindowBlur)
    return () => {
      window.removeEventListener('mouseup', onWindowMouseUp)
      window.removeEventListener('blur', onWindowBlur)
      endPanDrag()
    }
  }, [endPanDrag, cancelAllAnimations])

  const handleMouseDown = useCallback(
    (e: React.MouseEvent<HTMLDivElement>) => {
      if (e.button === 2 || e.button === 1) {
        startPanDrag(e.button, e.clientX, e.clientY)
        // Only track right-click for context menu
        if (e.button === 2) {
          rightClickStart.current = { x: e.clientX, y: e.clientY }
          rightClickDidDrag.current = false
          velocityIndex.current = 0
          velocityCount.current = 0
        }
        e.preventDefault()
      } else if (e.button === 0) {
        // During target selection: a left-click that misses every candidate
        // cancels (same as Esc), as long as free placement isn't armed: armed
        // mode owns its own full-canvas surface and commits on click.
        // Handled here on mousedown because empty canvas background never reaches
        // the 1x1 world div that hosts the click-to-cancel fallback.
        const panelTarget = canvasStoreApi.getState().pendingPlacement
        if (panelTarget && !panelTarget.freeArmed) {
          const t = e.target as HTMLElement
          if (!t.closest('[data-placement-choice]') && !t.closest('[data-node-id]')) {
            canvasStoreApi.getState().cancelPlacement()
            e.preventDefault()
            return
          }
        }

        // Hand tool: left-drag pans the canvas, even when the press lands on a
        // node (nodes let the event bubble here under Hand). No context menu, no
        // inertia, no marquee: just a straight pan.
        if (useCanvasUi.getState().activeTool === 'hand') {
          startPanDrag(0, e.clientX, e.clientY)
          e.preventDefault()
          return
        }

        // Left-click on canvas background (not on a node) => marquee selection or clear
        const target = e.target as HTMLElement
        const isOnNode = target.closest('[data-node-id]') !== null
        if (!isOnNode) {
          // Freeze any in-flight zoom/pan animation (a settling smooth-zoom from
          // a recent scroll, or leftover pan inertia) before anchoring the
          // marquee. The marquee corners are canvas-space and rendered inside the
          // world transform; if the transform keeps animating between mousemoves
          // the box drifts off the cursor ("the selection jumps"). handleWheel
          // also swallows wheel input while a marquee is active so nothing moves
          // the world mid-drag.
          cancelAllAnimations()
          const rect = canvasRef.current?.getBoundingClientRect()
          if (!rect) return
          const { zoomLevel, viewportOffset } = canvasStoreApi.getState()
          const startCanvas = viewToCanvas(
            { x: e.clientX - rect.left, y: e.clientY - rect.top },
            zoomLevel,
            viewportOffset,
          )
          const startCanvasX = startCanvas.x
          const startCanvasY = startCanvas.y

          const startClientX = e.clientX
          const startClientY = e.clientY
          const shiftHeld = e.shiftKey

          let didDrag = false
          let acquiredInteracting = false

          const handleMarqueeMove = (ev: MouseEvent) => {
            const dx = ev.clientX - startClientX
            const dy = ev.clientY - startClientY
            if (!didDrag && Math.sqrt(dx * dx + dy * dy) >= 4) {
              didDrag = true
              // Suppress iframe/webview/monaco/xterm hit-testing for the duration
              // of the marquee, exactly as every other canvas gesture does. The
              // focused panel's dim overlay is pointer-events:none, so without this
              // its webview/terminal/editor content swallows the window-level
              // mousemove/mouseup and the marquee freezes + mis-selects the moment
              // the cursor crosses onto the focused panel.
              acquireBodyClass('canvas-interacting', 'canvas-marquee')
              acquiredInteracting = true
              // Drop DOM focus from any panel (e.g. a Monaco textarea) so the
              // window-level keyboard shortcuts: Delete/Backspace over the new
              // selection: aren't swallowed by the editable that had focus.
              const active = document.activeElement
              if (active instanceof HTMLElement) active.blur()
            }
            if (didDrag) {
              const { zoomLevel: z, viewportOffset: vo } = canvasStoreApi.getState()
              const r = canvasRef.current?.getBoundingClientRect()
              if (!r) return
              const currentCanvas = viewToCanvas(
                { x: ev.clientX - r.left, y: ev.clientY - r.top },
                z,
                vo,
              )
              const currentCanvasX = currentCanvas.x
              const currentCanvasY = currentCanvas.y
              canvasStoreApi.getState().setMarquee({
                startX: startCanvasX,
                startY: startCanvasY,
                currentX: currentCanvasX,
                currentY: currentCanvasY,
              })
            }
          }

          const cleanupMarquee = () => {
            window.removeEventListener('mousemove', handleMarqueeMove)
            window.removeEventListener('mouseup', handleMarqueeUp)
            window.removeEventListener('blur', handleMarqueeBlur)
            if (cancelMarqueeRef.current === handleMarqueeBlur) {
              cancelMarqueeRef.current = null
            }
            if (acquiredInteracting) {
              releaseBodyClass('canvas-interacting')
              acquiredInteracting = false
            }
          }

          const handleMarqueeBlur = () => {
            cleanupMarquee()
            canvasStoreApi.getState().setMarquee(null)
          }

          const handleMarqueeUp = (ev: MouseEvent) => {
            cleanupMarquee()
            canvasStoreApi.getState().setMarquee(null)

            if (!didDrag) {
              // A click on an area's floor selects it, the innermost there;
              // with Shift it joins the selection, or leaves it.
              const { workspaceId, canvasId, pendingPlacement } = canvasStoreApi.getState()
              const areas = documentStoreFor(workspaceId)?.getSnapshot().canvases[canvasId]?.areas
              const area = areas && !pendingPlacement && areaAt(Object.values(areas), startCanvas)
              if (area && shiftHeld) canvasStoreApi.getState().toggleItemSelection({ kind: 'area', id: area.id })
              else if (area) canvasStoreApi.getState().selectItem({ kind: 'area', id: area.id })
              else canvasStoreApi.getState().clearSelection()
              return
            }

            // Compute final marquee rect in canvas-space
            const { zoomLevel: z, viewportOffset: vo } = canvasStoreApi.getState()
            const r = canvasRef.current?.getBoundingClientRect()
            if (!r) return
            const endCanvas = viewToCanvas({ x: ev.clientX - r.left, y: ev.clientY - r.top }, z, vo)
            const endCanvasX = endCanvas.x
            const endCanvasY = endCanvas.y
            const mx = Math.min(startCanvasX, endCanvasX)
            const my = Math.min(startCanvasY, endCanvasY)
            const mw = Math.abs(endCanvasX - startCanvasX)
            const mh = Math.abs(endCanvasY - startCanvasY)

            const { nodes, workspaceId, canvasId } = canvasStoreApi.getState()

            const marqueeRect = { origin: { x: mx, y: my }, size: { width: mw, height: mh } }
            const hit = thingsInWindow(
              marqueeRect,
              Object.values(nodes).filter((n) => n.animationState !== 'exiting'),
              documentStoreFor(workspaceId)?.getSnapshot().canvases[canvasId],
            )
            // select leaves the selection un-activated (no active lead), so
            // the marquee result renders uniformly as selection rings and the
            // glowing set is exactly the moved set: there's no separate focused
            // node that looks selected but doesn't move.
            canvasStoreApi.getState().select(hit, shiftHeld)
          }

          cancelMarqueeRef.current = handleMarqueeBlur
          window.addEventListener('mousemove', handleMarqueeMove)
          window.addEventListener('mouseup', handleMarqueeUp)
          window.addEventListener('blur', handleMarqueeBlur)
        }
      }
    },
    [canvasRef, canvasStoreApi, startPanDrag, cancelAllAnimations],
  )

  const handleMouseMove = useCallback(
    (e: React.MouseEvent<HTMLDivElement>) => {
      if (!isPanning.current || !lastPanPos.current) return

      // Check if the right-click has moved far enough to count as a drag
      if (!rightClickDidDrag.current && rightClickStart.current) {
        const dx = e.clientX - rightClickStart.current.x
        const dy = e.clientY - rightClickStart.current.y
        if (Math.sqrt(dx * dx + dy * dy) > RIGHT_CLICK_DRAG_THRESHOLD) {
          rightClickDidDrag.current = true
        }
      }

      const dx = e.clientX - lastPanPos.current.x
      const dy = e.clientY - lastPanPos.current.y

      // High-rate mice can send several moves per display frame. Keep input
      // deltas, but synchronize the world and native surfaces only once.
      dragPanDelta.current.x += dx
      dragPanDelta.current.y += dy
      if (!dragPanRaf.current) dragPanRaf.current = requestAnimationFrame(flushDragPan)

      lastPanPos.current = { x: e.clientX, y: e.clientY }

      // Record velocity sample for right-click drag inertia (circular buffer)
      if (panButton.current === 2) {
        velocityBuffer.current[velocityIndex.current] = { dx, dy, time: performance.now() }
        velocityIndex.current = (velocityIndex.current + 1) % 5
        if (velocityCount.current < 5) velocityCount.current++
      }
    },
    [flushDragPan],
  )

  const handleMouseUp = useCallback(
    (e: React.MouseEvent<HTMLDivElement>) => {
      if (e.button === 2) {
        // If the right-click never dragged, show the canvas background context menu
        //: but only if the click landed on empty canvas (not on a node).
        if (!rightClickDidDrag.current && rightClickStart.current) {
          const target = e.target as HTMLElement
          // A canvas item shows its own menu (CANVAS_ITEM_MENU).
          const item = target.closest('[data-canvas-item]')
          if (item) item.dispatchEvent(new CustomEvent(CANVAS_ITEM_MENU))
          const isOnInteractive = target.closest('[data-node-id], [data-placement-surface], [data-placement-choice]') !== null || item !== null
          if (!isOnInteractive) {
            const rect = canvasRef.current?.getBoundingClientRect()
            if (rect) {
              const viewPoint = {
                x: e.clientX - rect.left,
                y: e.clientY - rect.top,
              }
              const { zoomLevel, viewportOffset } = canvasStoreApi.getState()
              const canvasPoint = viewToCanvas(viewPoint, zoomLevel, viewportOffset)
              setCanvasContextMenu({
                x: e.clientX,
                y: e.clientY,
                canvasPoint,
              })
            }
          }
        }
      }

      if (e.button === 2 || e.button === panButton.current) {
        // Tear down the pan (refs, cursor, refcounted body class). Idempotent, so
        // it's harmless if the window-level mouseup fallback already ran for this
        // same release.
        endPanDrag()
      }

      // Start inertia after right-click drag release
      if (e.button === 2) {
        // Cancel any previously running inertia
        if (cancelInertia.current) {
          cancelInertia.current()
          cancelInertia.current = null
        }

        if (rightClickDidDrag.current && velocityCount.current >= 2) {
          // Read last 3 samples from circular buffer
          const now = performance.now()
          const recent: Array<{ dx: number; dy: number; time: number }> = []
          for (let i = 0; i < Math.min(3, velocityCount.current); i++) {
            const idx = (velocityIndex.current - 1 - i + 5) % 5
            recent.push(velocityBuffer.current[idx])
          }

          // Only use samples from the last 100ms
          const validSamples = recent.filter(s => now - s.time < 100)

          if (validSamples.length >= 2) {
            const avgDx = validSamples.reduce((sum, s) => sum + s.dx, 0) / validSamples.length
            const avgDy = validSamples.reduce((sum, s) => sum + s.dy, 0) / validSamples.length

            const speed = Math.hypot(avgDx, avgDy)
            if (speed > 2) {
              let velX = avgDx
              let velY = avgDy
              let lastTime = performance.now()
              const startTime = lastTime
              let rafId = 0

              const tick = () => {
                const now = performance.now()
                const dt = Math.min(now - lastTime, 32)
                lastTime = now

                // Frame-rate independent decay
                const factor = Math.pow(0.95, dt / 16.67)
                velX *= factor
                velY *= factor

                // Stop on low velocity or after 500ms max
                if ((Math.abs(velX) < 0.5 && Math.abs(velY) < 0.5) || now - startTime > 500) {
                  cancelInertia.current = null
                  return
                }

                const { viewportOffset, setViewportOffset } = canvasStoreApi.getState()
                const scale = dt / 16.67
                setViewportOffset({
                  x: viewportOffset.x + velX * scale,
                  y: viewportOffset.y + velY * scale,
                })

                rafId = requestAnimationFrame(tick)
              }

              rafId = requestAnimationFrame(tick)
              cancelInertia.current = () => {
                if (rafId) cancelAnimationFrame(rafId)
              }
            }
          }
        }

        velocityIndex.current = 0
        velocityCount.current = 0
      }
    },
    [canvasRef, endPanDrag],
  )

  // ---------------------------------------------------------------------------
  // Context menu: suppress the browser default (our custom menu is shown in
  // mouseup above; this just prevents the OS menu from also appearing).
  // ---------------------------------------------------------------------------

  const handleContextMenu = useCallback(
    (e: React.MouseEvent<HTMLDivElement>) => {
      e.preventDefault()
    },
    [],
  )

  return {
    handleWheel,
    handleMouseDown,
    handleMouseMove,
    handleMouseUp,
    handleContextMenu,
    canvasContextMenu,
    closeCanvasContextMenu,
  }
}
