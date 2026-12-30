// The grid of a terminal shown in a canvas panel. Every client shows that panel
// at the same size, so the grid is worked out from the size alone rather than
// measured: computers whose letters differ slightly still agree, and neither is
// ever in the other's way. Pure.

import { placementOf, type DockNode, type PanelId, type WorkspaceDocument } from '@workspace/document/contract'

/** A character cell, a canvas panel's border, the tab bar of each of its panes
 *  and the divider between two, in canvas units. A view fills its pane whatever
 *  its own cell measures. */
const CELL = { width: 7.2, height: 14 }
const BORDER = 2
const TAB_BAR = 26
const DIVIDER = 1

type Size = { width: number; height: number }

/** The pane that holds the panel, in a dock of `size`: a split shares it out by
 *  its ratios. */
function paneOf(dock: DockNode, panelId: PanelId, size: Size): Size | null {
  if (dock.kind === 'stack') return dock.panels.includes(panelId) ? size : null
  const side = dock.direction === 'horizontal' ? 'width' : 'height'
  const shared = size[side] - DIVIDER * (dock.children.length - 1)
  for (const [index, child] of dock.children.entries()) {
    const pane = paneOf(child, panelId, { ...size, [side]: shared * dock.ratios[index] })
    if (pane) return pane
  }
  return null
}

/** The grid of a terminal in a canvas panel, split or not (tabs share it); null
 *  in a dock, where each view measures its own. */
export function canvasGridOf(doc: WorkspaceDocument, panelId: PanelId): { cols: number; rows: number } | null {
  const placement = placementOf(doc, panelId)
  if (placement?.kind !== 'node') return null
  const node = doc.canvases[placement.dock.canvasId]?.nodes[placement.dock.nodeId]
  const pane = node && paneOf(node.dock, panelId, { width: node.rect.size.width - BORDER, height: node.rect.size.height - BORDER })
  if (!pane) return null
  // No PTY is larger than 2000 cells either way.
  const cells = (length: number, cell: number) => Math.min(2000, Math.max(1, Math.floor(length / cell + 1e-6)))
  return { cols: cells(pane.width, CELL.width), rows: cells(pane.height - TAB_BAR, CELL.height) }
}
