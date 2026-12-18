// A resolved drop to what it changes. A drop into a window is a document op
// only when the panel's window changes, plus a spot in this client's window
// layout for where it lands; a drop on a canvas is one document op (13.5).
// The drag shows only a ghost while it runs; the release commits.

import {
  dockOf,
  dockStacks,
  findStack,
  isCanvasDock,
  placementOf,
  type DocChange,
  type DockNode,
  type WindowId,
  type WorkspaceDocument,
} from '@workspace/document/contract'
import type { LayoutSpot } from '@client/document'
import type { Point, Rect, Size } from '@workspace/canvas/contract'
import { canLiveOnCanvas } from '@client/host'
import type { DragPanel, DragSource, DropTarget } from './types'
import { groupMemberOffsets } from './geometry'

export interface DropContext {
  newId(): string
  /** This client's layout of a window. */
  layoutOf(windowId: WindowId): DockNode | null
}

export interface DropResult {
  /** Document changes, in order; empty for a move inside a window's layout. */
  changes: DocChange[]
  /** Where the panel shows in this client's layout of the window it lands in. */
  layout?: { windowId: WindowId; spot: LayoutSpot }
}

/** What a drop changes; null for a no-op or a refused drop. A `detach` target
 *  moves the panel into a new window (`moveIntoNewWindow`). */
export function dropChanges(
  doc: WorkspaceDocument,
  source: DragSource,
  target: DropTarget,
  panel: DragPanel,
  ctx: DropContext,
): DropResult | null {
  if (!doc.panels[panel.id]) return null
  switch (target.kind) {
    case 'canvas-reposition': {
      const canvas = doc.canvases[target.canvasId]
      const node = canvas?.nodes[target.nodeId]
      if (!node) return null
      const rects = [{ nodeId: node.id, rect: { origin: target.origin, size: node.rect.size } }]
      // A group moves every member with the anchor's (snapped) origin.
      for (const { nodeId, offset } of groupMemberOffsets(source)) {
        const other = canvas.nodes[nodeId]
        if (!other) continue
        rects.push({ nodeId, rect: { origin: { x: target.origin.x + offset.x, y: target.origin.y + offset.y }, size: other.rect.size } })
      }
      return { changes: [{ kind: 'setNodeRects', canvasId: canvas.id, rects }] }
    }

    case 'canvas-add': {
      if (!canLiveOnCanvas(panel.type) || !doc.canvases[target.canvasId]) return null
      return { changes: [{
        kind: 'placePanel',
        id: panel.id,
        at: { to: 'canvas', canvasId: target.canvasId, nodeId: ctx.newId(), stackId: ctx.newId(), rect: { origin: target.origin, size: target.size } },
      }] }
    }

    case 'dock-zone': {
      if (!isCanvasDock(target.dock)) {
        const layout = ctx.layoutOf(target.dock.windowId)
        const first = dockStacks(layout)[0]
        const spot: LayoutSpot | null = target.edge && layout
          ? { to: 'split', beside: layout.id, side: target.edge }
          : first ? { to: 'stack', stackId: first.id } : null
        return intoWindow(doc, panel.id, target.dock.windowId, spot)
      }
      const tree = dockOf(doc, target.dock)
      if (!tree) return null
      return { changes: [{
        kind: 'placePanel',
        id: panel.id,
        at: target.edge
          ? { to: 'split', dock: target.dock, beside: tree.id, side: target.edge, stackId: ctx.newId(), splitId: ctx.newId() }
          : { to: 'stack', dock: target.dock, stackId: dockStacks(tree)[0].id },
      }] }
    }

    case 'dock-tab':
    case 'dock-split': {
      const tree = isCanvasDock(target.dock) ? dockOf(doc, target.dock) : ctx.layoutOf(target.dock.windowId)
      const stack = tree ? findStack(tree, target.stackId) : null
      if (!stack) return null
      // A lone tab dropped on its own tab bar stays put.
      if (target.kind === 'dock-tab' && source.origin.kind === 'dock-tab' && source.origin.stackId === target.stackId
        && stack.panels.length <= 1 && stack.panels[0] === panel.id) return null
      if (!isCanvasDock(target.dock)) {
        const spot: LayoutSpot = target.kind === 'dock-tab'
          ? { to: 'stack', stackId: target.stackId }
          : { to: 'split', beside: target.stackId, side: target.edge }
        return intoWindow(doc, panel.id, target.dock.windowId, spot)
      }
      const change: DocChange = target.kind === 'dock-tab'
        ? { kind: 'placePanel', id: panel.id, at: { to: 'stack', dock: target.dock, stackId: target.stackId } }
        : { kind: 'placePanel', id: panel.id, at: { to: 'split', dock: target.dock, beside: target.stackId, side: target.edge, stackId: ctx.newId(), splitId: ctx.newId() } }
      return { changes: [change] }
    }

    case 'detach':
      return null
  }
}

/** A drop into a window: a document op only when the panel comes from
 *  elsewhere, and the spot it shows at on this client. */
function intoWindow(doc: WorkspaceDocument, panelId: string, windowId: WindowId, spot: LayoutSpot | null): DropResult | null {
  if (!doc.windows[windowId]) return null
  const placement = placementOf(doc, panelId)
  const inWindow = placement?.kind === 'window' && placement.windowId === windowId
  if (inWindow && !spot) return null
  return {
    changes: inWindow ? [] : [{ kind: 'placePanel', id: panelId, at: { to: 'window', windowId } }],
    ...(spot ? { layout: { windowId, spot } } : {}),
  }
}

/** Where the detached window opens on this device: at the drop point. */
export function detachBounds(screen: Point, grab: Point, size: Size): Rect {
  return { origin: { x: Math.round(screen.x - grab.x), y: Math.round(screen.y - grab.y) }, size: { width: Math.round(size.width), height: Math.round(size.height) } }
}
