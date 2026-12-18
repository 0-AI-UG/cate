// The placement index: where every panel, stack, split and node is. Derived
// from the document and never stored, so it cannot disagree with it. Cached
// per document object (documents are immutable).
//
// A panel in a window is placed in that window; which stack shows it there is
// each client's window layout (`client/document`), never the document's.

import { visitDock, type DockNode } from './dock'
import type { CanvasDockRef, DockRef } from './ops'
import type {
  CanvasId,
  NodeId,
  PanelId,
  SplitId,
  StackId,
  WindowId,
  WorkspaceDocument,
} from './schema'

export type Placement =
  /** In a window's panel list, at `index`. */
  | { kind: 'window'; windowId: WindowId; index: number }
  /** A tab of a canvas node's mini dock, at `index` in its stack. */
  | { kind: 'node'; dock: CanvasDockRef; stackId: StackId; index: number }

export interface DocIndex {
  placements: ReadonlyMap<PanelId, Placement>
  /** Stacks and splits of canvas node mini docks. */
  stacks: ReadonlyMap<StackId, CanvasDockRef>
  splits: ReadonlyMap<SplitId, CanvasDockRef>
  nodes: ReadonlyMap<NodeId, CanvasId>
  /** The canvas panel showing each canvas. */
  canvasPanels: ReadonlyMap<CanvasId, PanelId>
}

const cache = new WeakMap<WorkspaceDocument, DocIndex>()

export function docIndex(doc: WorkspaceDocument): DocIndex {
  let index = cache.get(doc)
  if (!index) {
    index = buildIndex(doc)
    cache.set(doc, index)
  }
  return index
}

function buildIndex(doc: WorkspaceDocument): DocIndex {
  const placements = new Map<PanelId, Placement>()
  const stacks = new Map<StackId, CanvasDockRef>()
  const splits = new Map<SplitId, CanvasDockRef>()
  const nodes = new Map<NodeId, CanvasId>()
  const canvasPanels = new Map<CanvasId, PanelId>()

  const add = (root: DockNode, dock: CanvasDockRef) => {
    visitDock(root, (node) => {
      if (node.kind === 'split') {
        splits.set(node.id, dock)
        return
      }
      stacks.set(node.id, dock)
      node.panels.forEach((panelId, index) => placements.set(panelId, { kind: 'node', dock, stackId: node.id, index }))
    })
  }
  for (const window of Object.values(doc.windows)) {
    window.panels.forEach((panelId, index) => placements.set(panelId, { kind: 'window', windowId: window.id, index }))
  }
  for (const canvas of Object.values(doc.canvases)) {
    for (const node of Object.values(canvas.nodes)) {
      nodes.set(node.id, canvas.id)
      add(node.dock, { canvasId: canvas.id, nodeId: node.id })
    }
  }
  for (const panel of Object.values(doc.panels)) {
    if (panel.canvasId) canvasPanels.set(panel.canvasId, panel.id)
  }
  return { placements, stacks, splits, nodes, canvasPanels }
}

/** Where a panel is placed, or null for an unknown panel. */
export function placementOf(doc: WorkspaceDocument, panelId: PanelId): Placement | null {
  return docIndex(doc).placements.get(panelId) ?? null
}

export function isCanvasDock(dock: DockRef): dock is CanvasDockRef {
  return 'canvasId' in dock
}

export function sameDockRef(a: DockRef, b: DockRef): boolean {
  if (isCanvasDock(a)) return isCanvasDock(b) && a.canvasId === b.canvasId && a.nodeId === b.nodeId
  return !isCanvasDock(b) && a.windowId === b.windowId
}

/** The mini dock of a canvas node; undefined when the node does not exist. */
export function dockOf(doc: WorkspaceDocument, dock: CanvasDockRef): DockNode | undefined {
  return doc.canvases[dock.canvasId]?.nodes[dock.nodeId]?.dock
}
