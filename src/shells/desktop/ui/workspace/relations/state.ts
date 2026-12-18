// What a relation gesture shows before it reaches the document: the waypoint
// of a connection being bent, and the note or port a dragged one would end on
// (a panel is outlined by its node).

import { create } from 'zustand'
import type { Point } from '@workspace/canvas/contract'

interface RelationUiState {
  waypointPreview: Record<string, Point>
  previewWaypoint(relationId: string, point: Point | null): void
  /** `relationEndKey` of the note or port under a dragged connection. */
  dropTarget: string | null
}

export const useRelationUi = create<RelationUiState>((set) => ({
  waypointPreview: {},
  previewWaypoint: (relationId, point) => set((s) => {
    const next = { ...s.waypointPreview }
    if (point) next[relationId] = point
    else delete next[relationId]
    return { waypointPreview: next }
  }),
  dropTarget: null,
}))
