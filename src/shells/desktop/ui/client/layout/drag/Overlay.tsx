// The ghost and drop indicator of the drag in this window, portalled over
// everything. A node's indicator clips to its canvas.

import React from 'react'
import { PanelTitle, usePanelTitles } from '../../host'
import { createPortal } from 'react-dom'
import { sameDockRef } from '@workspace/document/contract'
import { documentStoreFor } from '@client/document'
import { NODE_CORNER_RADIUS } from '../canvas/constants'
import { useDragStore } from './store'
import type { DragSource, DropTarget } from './types'
import { canvasSurfaceAt, getDropZoneEntries } from './registry'
import { ghostScreenRect, groupMemberOffsets } from './geometry'

export function DragOverlay() {
  const isDragging = useDragStore((s) => s.isDragging)
  const panel = useDragStore((s) => s.panel)
  const source = useDragStore((s) => s.source)
  const grab = useDragStore((s) => s.grab)
  const ghostSize = useDragStore((s) => s.ghostSize)
  const ghostZoom = useDragStore((s) => s.ghostZoom)
  const cursor = useDragStore((s) => s.cursor)
  const target = useDragStore((s) => s.target)

  const thing = source?.origin.kind === 'new' ? source.origin.thing : null
  if (!isDragging || !(panel || thing) || !cursor || !grab || !ghostSize) return null
  // Native main-process ghost owns the visual when cursor is outside.
  if (!cursor.insideWindow) return null

  // ghostZoom was frozen at drag-start (= the source canvas's zoom). For a
  // canvas-node source it keeps the ghost size + grab offset stable as the
  // cursor crosses zones, mirroring the source visually.
  //
  // But a source that ISN'T on a canvas (dock tab, panel window) is frozen at
  // zoom 1, while a canvas-add drop sizes the landed node by ghostSize in
  // canvas-space, i.e. rendered at the *target* canvas's current zoom. Freezing
  // at 1 makes the ghost preview the wrong footprint whenever that canvas isn't
  // at 100%. So when such a source hovers a canvas, render the ghost at the
  // target canvas's live zoom so it previews the real landing size.
  const renderZoom =
    source && source.origin.kind !== 'canvas-node' && target?.kind === 'canvas-add'
      ? target.zoom
      : ghostZoom

  // When snap-to-grid is active and the cursor is over a canvas, resolveDrop
  // attaches `ghostRect`, the screen-px rect of the snapped landing cell, so
  // the ghost previews where the panel will actually land (visibly stepping
  // between grid cells as you drag). Otherwise the ghost free-tracks the cursor
  // 1:1, mirroring the panel under the pointer.
  const snappedRect =
    target && (target.kind === 'canvas-reposition' || target.kind === 'canvas-add')
      ? target.ghostRect
      : undefined
  const rect = snappedRect ?? ghostScreenRect(cursor.client, grab, ghostSize, renderZoom)

  // Group drag: draw a ghost for every other selected member too, each offset
  // from the anchor ghost by its canvas-space start delta (× renderZoom). The
  // anchor's rect already tracks the cursor (or the snapped cell), so members
  // ride along keeping their original relative spacing, matching the commit,
  // which translates every member by the same snapped anchor delta.
  const nodes = source?.origin.kind === 'canvas-node'
    ? documentStoreFor(source.workspaceId)?.getSnapshot().canvases[source.origin.canvasId]?.nodes ?? {}
    : {}
  const memberGhosts = source ? memberGhostRects(source, nodes, rect, renderZoom) : []

  return createPortal(
    <div data-drag-overlay="true" style={{ position: 'fixed', inset: 0, pointerEvents: 'none', zIndex: 10000 }}>
      <GhostWindow
        left={rect.left}
        top={rect.top}
        width={rect.width}
        height={rect.height}
        zoom={renderZoom}
        title={thing ? <>{thing.icon}<span className="min-w-0 truncate">{thing.label}</span></>
          : source && panel ? <DragPanelTitle workspaceId={source.workspaceId} panel={panel} /> : panel && <PanelTitle record={panel} iconSize={11} />}
      />
      {memberGhosts.map((m) => (
        <GhostWindow key={m.key} left={m.left} top={m.top} width={m.width} height={m.height} zoom={renderZoom} title="" />
      ))}
      <DropIndicator target={target} />
    </div>,
    document.body,
  )
}

// -----------------------------------------------------------------------------
// Group-drag member ghosts, one rect per other selected node, positioned by
// its canvas-space offset from the anchor node at drag-start. Sizes are read
// live from the source canvas store (members don't move until commit).
// -----------------------------------------------------------------------------

export function memberGhostRects(
  source: DragSource,
  nodes: Readonly<Record<string, { rect: { size: { width: number; height: number } } }>>,
  anchorRect: { left: number; top: number; width: number; height: number },
  renderZoom: number,
): { key: string; left: number; top: number; width: number; height: number }[] {
  const out: { key: string; left: number; top: number; width: number; height: number }[] = []
  for (const { nodeId, offset } of groupMemberOffsets(source)) {
    const node = nodes[nodeId]
    if (!node) continue
    out.push({
      key: nodeId,
      left: anchorRect.left + offset.x * renderZoom,
      top: anchorRect.top + offset.y * renderZoom,
      width: node.rect.size.width * renderZoom,
      height: node.rect.size.height * renderZoom,
    })
  }
  return out
}

// -----------------------------------------------------------------------------
// Ghost: the frame of what will land, at the canvas's zoom. A panel has its
// title bar and body; something no taller than a label is all title.
// -----------------------------------------------------------------------------

/** Canvas-space height up to which a ghost is all title. */
const LABEL_HEIGHT = 48

function GhostWindow({
  left,
  top,
  width,
  height,
  zoom,
  title,
}: {
  left: number
  top: number
  width: number
  height: number
  zoom: number
  title: React.ReactNode
}) {
  const label = height <= LABEL_HEIGHT * zoom
  return (
    <div
      data-drag-overlay-ghost="true"
      style={{
        position: 'absolute',
        left,
        top,
        width,
        height,
        borderRadius: NODE_CORNER_RADIUS * zoom,
        border: '1.5px solid var(--drop-outline)',
        background: 'var(--drop-fill)',
        boxShadow: '0 8px 24px var(--shadow-node)',
        pointerEvents: 'none',
        display: 'flex',
        flexDirection: 'column',
        overflow: 'hidden',
      }}
    >
      <div
        style={{
          ...(label
            ? { flex: 1, minHeight: 0, gap: 8 * zoom, padding: `0 ${13 * zoom}px`, fontSize: 13 * zoom }
            : { height: 24, flexShrink: 0, gap: 6, padding: '0 10px', fontSize: 11, borderBottom: '1px solid var(--border-subtle)' }),
          background: 'var(--surface-2)',
          display: 'flex',
          alignItems: 'center',
          color: 'var(--text-primary)',
          fontWeight: 500,
          letterSpacing: 0.2,
        }}
      >
        {title}
      </div>
      {!label && <div
        style={{
          flex: 1,
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'center',
          color: 'var(--drop-label)',
          fontSize: 11,
          fontWeight: 500,
          userSelect: 'none',
        }}
      >
        Drop to place
      </div>}
    </div>
  )
}

// -----------------------------------------------------------------------------
// Drop indicator, for dock targets, paints a translucent rect over the target
// stack's edge / tab bar. Canvas-* and detach targets need no extra indicator
// (the ghost itself shows the landing position).
// -----------------------------------------------------------------------------

type Rect = { left: number; top: number; width: number; height: number }

function DropIndicator({ target }: { target: DropTarget | null }) {
  if (!target) return null
  // dock-tab: DockTabStack itself renders an inline "+ new tab" placeholder at
  // the actual insertion slot, drawing a full-width rect over the tab bar
  // here would just obscure that more precise affordance.
  if (target.kind === 'dock-tab') return null
  if (target.kind !== 'dock-split' && target.kind !== 'dock-zone') {
    return null
  }
  // A window edge strip draws its own indicator (EdgeDropIndicator).
  if (target.kind === 'dock-zone' && target.edge) return null

  const stack = lookupStackRect(target)
  if (!stack) return null
  const { rect: stackRect, clip } = stack

  if (target.kind === 'dock-zone') {
    // Clamp to the stack's canvas container (if any) so the indicator never
    // paints over the sidebar or the canvas tab-bar strip, a per-node mini-dock
    // rect extends under those when the node sits past the canvas edge (its DOM
    // rect ignores the canvas's overflow-clip).
    const r = clampToClip(stackRect, clip)
    if (!r) return null
    return (
      <div
        data-drag-indicator="zone"
        style={{
          position: 'absolute',
          left: r.left,
          top: r.top,
          width: r.width,
          height: r.height,
          backgroundColor: 'var(--drop-fill)',
          border: '2px dashed var(--drop-outline)',
          borderRadius: 6,
          pointerEvents: 'none',
        }}
      />
    )
  }

  // dock-split: half the rect on the edge.
  const edge = target.edge
  const half: Rect = {
    left: stackRect.left,
    top: stackRect.top,
    width: stackRect.width,
    height: stackRect.height,
  }
  if (edge === 'top') half.height = stackRect.height / 2
  else if (edge === 'bottom') {
    half.top = stackRect.top + stackRect.height / 2
    half.height = stackRect.height / 2
  } else if (edge === 'left') half.width = stackRect.width / 2
  else if (edge === 'right') {
    half.left = stackRect.left + stackRect.width / 2
    half.width = stackRect.width / 2
  }

  const r = clampToClip(half, clip)
  if (!r) return null
  return (
    <div
      data-drag-indicator={`split-${edge}`}
      style={{
        position: 'absolute',
        left: r.left,
        top: r.top,
        width: r.width,
        height: r.height,
        backgroundColor: 'var(--drop-fill)',
        border: '2px solid var(--drop-outline)',
        borderRadius: 6,
        pointerEvents: 'none',
      }}
    />
  )
}

/** Intersect a screen-px rect with its clip rect (the stack's canvas container).
 *  Returns null when there's no overlap. With no clip, the rect passes through. */
function clampToClip(rect: Rect, clip: Rect | null): Rect | null {
  if (!clip) return rect
  const left = Math.max(rect.left, clip.left)
  const top = Math.max(rect.top, clip.top)
  const right = Math.min(rect.left + rect.width, clip.left + clip.width)
  const bottom = Math.min(rect.top + rect.height, clip.top + clip.height)
  if (right <= left || bottom <= top) return null
  return { left, top, width: right - left, height: bottom - top }
}

function lookupStackRect(target: DropTarget): { rect: Rect; clip: Rect | null } | null {
  if (target.kind !== 'dock-split' && target.kind !== 'dock-tab' && target.kind !== 'dock-zone') return null
  for (const entry of getDropZoneEntries()) {
    if (entry.workspaceId !== target.workspaceId || !sameDockRef(entry.dock, target.dock)) continue
    const matches = target.kind === 'dock-zone'
      ? !entry.stackId && !entry.edge
      : entry.stackId === target.stackId
    if (!matches) continue
    const r = entry.getRect()
    if (!r) continue
    // A node's mini dock clips to its canvas; a window dock has no clip.
    const element = entry.getElement?.() ?? null
    const container = element ? canvasSurfaceAt(element)?.getElement() : null
    const cr = container?.getBoundingClientRect() ?? null
    return {
      rect: { left: r.left, top: r.top, width: r.width, height: r.height },
      clip: cr ? { left: cr.left, top: cr.top, width: cr.width, height: cr.height } : null,
    }
  }
  return null
}

function DragPanelTitle({ workspaceId, panel }: { workspaceId: string; panel: { id: string; type: string; title: string } }) {
  const titles = usePanelTitles(workspaceId)
  const record = documentStoreFor(workspaceId)?.getSnapshot().panels[panel.id]
  return <PanelTitle {...(record ? titles.props(record) : { record: panel, decoration: titles.decorations[panel.id] })} iconSize={11} />
}
