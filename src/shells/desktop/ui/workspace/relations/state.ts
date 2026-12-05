// The waypoint of a connection being bent, before it is saved to the document.

import { create } from 'zustand'
import type { Point } from '@workspace/canvas/contract'

interface RelationUiState {
  waypointPreview: Record<string, Point>
  previewWaypoint(relationId: string, point: Point | null): void
}

export const useRelationUi = create<RelationUiState>((set) => ({
  waypointPreview: {},
  previewWaypoint: (relationId, point) => set((s) => {
    const next = { ...s.waypointPreview }
    if (point) next[relationId] = point
    else delete next[relationId]
    return { waypointPreview: next }
  }),
}))
