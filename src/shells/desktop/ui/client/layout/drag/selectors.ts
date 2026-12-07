// What the current drag stands in for. A whole-node drag (with every other
// member of a group move) hides each node while its ghost takes its place; a
// tab dragged out of a node hides only the tab. Views ask these selectors
// rather than reading the drag source themselves.

import { useStoreWithEqualityFn } from 'zustand/traditional'
import { shallow } from 'zustand/shallow'
import type { Point } from '@workspace/canvas/contract'
import { useDragStore, type PendingDetach } from './store'
import type { DragState } from './types'
import { groupMemberOffsets } from './geometry'

type GhostState = Pick<DragState, 'isDragging' | 'source' | 'target'> & { pendingDetach: readonly PendingDetach[] }

/** Every canvas node a ghost currently stands in for, with the canvas-space
 *  origin its ghost previews on the source canvas (null while the ghost is
 *  elsewhere: another canvas, a dock, outside the window). Covers the anchor,
 *  the other members of a group move (where the commit will put them), and
 *  nodes whose detach commit is still settling (drag state already reset,
 *  node not yet removed) so they do not flash back. */
export function selectGhostedNodes(state: GhostState): Record<string, Point | null> {
  const out: Record<string, Point | null> = {}
  const origin = state.source?.origin
  if (state.isDragging && origin?.kind === 'canvas-node') {
    const anchor = state.target?.kind === 'canvas-reposition' ? state.target.origin : null
    out[origin.nodeId] = anchor
    for (const { nodeId, offset } of groupMemberOffsets(state.source)) {
      out[nodeId] = anchor ? { x: anchor.x + offset.x, y: anchor.y + offset.y } : null
    }
  }
  for (const p of state.pendingDetach) if (p.nodeId !== null && !(p.nodeId in out)) out[p.nodeId] = null
  return out
}

/** Per-tab variant: is THIS panelId the tab currently being detached? A
 *  whole-node drag hides the host node instead, which covers the tab. */
export function selectDragSourceRoleForTab(
  state: DragState,
  panelId: string,
): 'tab' | null {
  if (!state.isDragging || !state.source) return null
  const src = state.source
  if (src.origin.kind === 'dock-tab' && src.panelId === panelId) return 'tab'
  return null
}

/** Visibility for an individual dock tab. `hidden` is true while THIS panel
 *  is the dock-tab source in flight, or while its detach commit is pending
 *  (nodeId === null distinguishes dock-tab sources, whole-node pending
 *  detaches hide the host node instead, which covers the tab). */
export function useTabSourceVisibility(panelId: string): {
  hidden: boolean
  role: 'tab' | null
} {
  return useStoreWithEqualityFn(
    useDragStore,
    (s) => {
      const role = selectDragSourceRoleForTab(s, panelId)
      const pending = s.pendingDetach.some((p) => p.panelId === panelId && p.nodeId === null)
      return { hidden: role === 'tab' || pending, role }
    },
    shallow,
  )
}
