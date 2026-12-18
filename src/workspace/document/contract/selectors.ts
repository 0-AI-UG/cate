// Read-side queries the client mirror and the layout views use.

import { dockPanels, dockStacks, type DockStack } from './dock'
import type { CanvasDockRef } from './ops'
import { docIndex, dockOf, placementOf } from './placement'
import type { CanvasId, PanelId, PanelRecord, WindowId, WorkspaceDocument } from './schema'

type Doc = WorkspaceDocument

/** Panels on a canvas, node by node in tree order. */
export function panelsOnCanvas(doc: Doc, canvasId: CanvasId): PanelId[] {
  const canvas = doc.canvases[canvasId]
  if (!canvas) return []
  return Object.values(canvas.nodes).flatMap((node) => dockPanels(node.dock))
}

/** Panels a window shows: its own panels in list order, and the panels on
 *  every canvas whose canvas panel is in that window. */
export function panelsInWindow(doc: Doc, windowId: WindowId): PanelId[] {
  const window = doc.windows[windowId]
  if (!window) return []
  const out: PanelId[] = []
  for (const id of window.panels) {
    out.push(id)
    const canvasId = doc.panels[id]?.canvasId
    if (canvasId) out.push(...panelsOnCanvas(doc, canvasId))
  }
  return out
}

/** The canvas panel showing a canvas. */
export function canvasPanelOf(doc: Doc, canvasId: CanvasId): PanelRecord | null {
  const id = docIndex(doc).canvasPanels.get(canvasId)
  return id ? doc.panels[id] ?? null : null
}

/** The canvas a panel sits on, or null for a panel in a window. */
export function canvasOf(doc: Doc, panelId: PanelId): CanvasId | null {
  const placement = placementOf(doc, panelId)
  return placement?.kind === 'node' ? placement.dock.canvasId : null
}

/** Where a panel on a canvas goes into the dock: the window of the canvas
 *  panel showing its canvas, right after that panel (`after`, where this
 *  client's window layout puts it). Null for a panel that is not on a canvas. */
export function dockTargetOf(doc: Doc, panelId: PanelId): { windowId: WindowId; after: PanelId } | null {
  const canvasId = canvasOf(doc, panelId)
  const canvasPanel = canvasId ? canvasPanelOf(doc, canvasId) : null
  const home = canvasPanel ? placementOf(doc, canvasPanel.id) : null
  if (!canvasPanel || home?.kind !== 'window') return null
  return { windowId: home.windowId, after: canvasPanel.id }
}

/** The window a panel shows in: its own window, or the window of the canvas
 *  panel whose canvas it sits on. */
export function windowOf(doc: Doc, panelId: PanelId): WindowId | null {
  const placement = placementOf(doc, panelId)
  if (!placement) return null
  if (placement.kind === 'window') return placement.windowId
  const canvasPanel = canvasPanelOf(doc, placement.dock.canvasId)
  const outer = canvasPanel ? placementOf(doc, canvasPanel.id) : null
  return outer?.kind === 'window' ? outer.windowId : null
}

/** The stacks of a canvas node's mini dock, in tree order. */
export function stacksIn(doc: Doc, dock: CanvasDockRef): DockStack[] {
  return dockStacks(dockOf(doc, dock))
}

/** Every canvas node stack in the document with its dock. */
export function allStacks(doc: Doc): { dock: CanvasDockRef; stack: DockStack }[] {
  const out: { dock: CanvasDockRef; stack: DockStack }[] = []
  for (const canvas of Object.values(doc.canvases)) {
    for (const node of Object.values(canvas.nodes)) {
      for (const stack of dockStacks(node.dock)) out.push({ dock: { canvasId: canvas.id, nodeId: node.id }, stack })
    }
  }
  return out
}

/** Every placed panel in document order: window panel lists, then canvases.
 *  A canvas panel always comes before the panels on its canvas. */
export function documentOrder(doc: Doc): PanelId[] {
  return [
    ...Object.values(doc.windows).flatMap((window) => window.panels),
    ...allStacks(doc).flatMap(({ stack }) => stack.panels),
  ]
}
