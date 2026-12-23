// Edge and corner resize of a canvas node (`startEdgeResize`). Neighbours
// sharing the dragged edge resize with it. The geometry previews locally each
// frame and goes to the document as one `setNodeRects` op on release.

import type React from 'react'
import { useCallback, useEffect, useRef } from 'react'
import { findSharedBorders, type Size } from '@workspace/canvas/contract'
import type { NodeId } from '@workspace/document/contract'
import type { CanvasViewStore } from './store'
import { startEdgeResize } from './edgeResize'
import { isCardinalEdge, type ResizeEdge } from './parts/resizeEdge'
import { canMoveNode } from './rules'

/** `minSizeOf` gives a node's minimum size (its active panel's definition). */
export function useNodeResize(
  nodeId: NodeId,
  store: CanvasViewStore,
  minSizeOf: (nodeId: NodeId) => Size,
): { handleResizeStart: (e: React.MouseEvent, edge: ResizeEdge) => void } {
  const cancelRef = useRef<(() => void) | null>(null)
  useEffect(() => () => cancelRef.current?.(), [])

  const handleResizeStart = useCallback((e: React.MouseEvent, edge: ResizeEdge) => {
    e.preventDefault()
    e.stopPropagation()
    const state = store.getState()
    const node = state.nodes[nodeId]
    if (!node || !canMoveNode(node)) return
    // A press while a previous resize is live would pin the cursor twice.
    cancelRef.current?.()

    const neighbors = isCardinalEdge(edge)
      ? findSharedBorders(nodeId, edge, state.nodes)
        .filter((b) => canMoveNode(state.nodes[b.neighborId]))
        .map((b) => {
          const n = state.nodes[b.neighborId]
          return { id: n.id, startOrigin: { ...n.origin }, startSize: { ...n.size }, minSize: minSizeOf(n.id) }
        })
      : []

    cancelRef.current = startEdgeResize(e, edge, {
      rect: { origin: node.origin, size: node.size },
      minSize: minSizeOf(nodeId),
      neighbors,
      zoom: () => store.getState().zoomLevel,
      preview: (rect, others) => store.getState().previewRects([
        { nodeId, rect },
        ...others.map((n) => ({ nodeId: n.id, rect: n.rect })),
      ]),
      commit: () => {
        cancelRef.current = null
        store.getState().commitPreview()
      },
    })
  }, [nodeId, store, minSizeOf])

  return { handleResizeStart }
}
