// The grid of a terminal shown in a canvas panel. Every client shows that panel
// at the same size, so the grid is worked out from the size alone rather than
// measured: computers whose letters differ slightly still agree, and neither is
// ever in the other's way. Pure.

import { placementOf, type PanelId, type WorkspaceDocument } from '@workspace/document/contract'

/** A character cell and a canvas panel's chrome (border, tab bar) in canvas
 *  units. A view fills the panel whatever its own cell measures. */
const CELL = { width: 7.2, height: 14 }
const CHROME = { width: 2, height: 28 }

/** The grid of a terminal in a canvas panel of its own (tabs share it); null in
 *  a dock or a split, where each view measures its own. */
export function canvasGridOf(doc: WorkspaceDocument, panelId: PanelId): { cols: number; rows: number } | null {
  const placement = placementOf(doc, panelId)
  if (placement?.kind !== 'node') return null
  const node = doc.canvases[placement.dock.canvasId]?.nodes[placement.dock.nodeId]
  if (node?.dock.kind !== 'stack') return null
  // No PTY is larger than 2000 cells either way.
  const cells = (length: number, cell: number) => Math.min(2000, Math.max(1, Math.floor(length / cell + 1e-6)))
  return { cols: cells(node.rect.size.width - CHROME.width, CELL.width), rows: cells(node.rect.size.height - CHROME.height, CELL.height) }
}
