// Closing a canvas panel removes the canvas and the panels on it. While another
// canvas stays, the panels can move there instead.

import { clientUi } from '@kernel/interaction'
import { newId, type PanelClose } from '@client/host'
import { newNodeRect } from '@workspace/canvas/contract'
import { applyOp, dockPanels, panelsOnCanvas, placementSpace, type DocChange } from '@workspace/document/contract'

export type CanvasCloseChoice = 'move' | 'close' | 'cancel'

declare module '@kernel/interaction/contract' {
  interface ClientUi {
    /** A canvas with panels closes while another stays. Without this the
     *  panels close with it, after the usual question. */
    confirmCloseCanvas?(request: { panelCount: number }): Promise<CanvasCloseChoice>
  }
}

export const canvasHolds: NonNullable<PanelClose['holds']> = async ({ doc, record, closing }) => {
  const canvas = record.canvasId ? doc.canvases[record.canvasId] : undefined
  const panels = canvas ? panelsOnCanvas(doc, canvas.id) : []
  const target = Object.values(doc.panels).find((panel) => panel.canvasId && !closing.has(panel.id) && doc.canvases[panel.canvasId])?.canvasId
  const ask = clientUi().confirmCloseCanvas
  if (!canvas || !target || panels.length === 0 || !ask) return null
  const choice = await ask({ panelCount: panels.length })
  if (choice !== 'move') return choice
  // Each panel lands as its own node, where its node was if that is free.
  const changes: DocChange[] = []
  for (const node of Object.values(canvas.nodes)) {
    for (const id of dockPanels(node.dock)) {
      const rect = newNodeRect(placementSpace(doc, doc.canvases[target]), node.rect.size, { position: node.rect.origin })
      const change: DocChange = { kind: 'placePanel', id, at: { to: 'canvas', canvasId: target, nodeId: newId(), stackId: newId(), rect } }
      doc = applyOp(doc, change).doc
      changes.push(change)
    }
  }
  return { panels, changes }
}
