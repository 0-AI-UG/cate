// New areas and notes from the desktop canvas: at the point its menu opened,
// else in the middle of the view, then straight into editing their text.

import { createArea, createNote } from '@client/host'
import { viewToCanvas, type Point } from '@workspace/canvas/contract'
import type { CanvasViewStore } from '../store'
import { useItemGesture } from './gesture'

function viewCenter(store: CanvasViewStore): Point {
  const { containerSize, zoomLevel, viewportOffset } = store.getState()
  return viewToCanvas({ x: containerSize.width / 2, y: containerSize.height / 2 }, zoomLevel, viewportOffset)
}

/** Adds a note; returns its id. */
export function addCanvasNote(workspaceId: string, canvasId: string, store: CanvasViewStore, point?: Point): string | null {
  const id = createNote(workspaceId, canvasId, point ?? viewCenter(store))
  if (id) useItemGesture.getState().setEditing({ kind: 'note', id })
  return id
}

/** Adds an area around the selected nodes, else at the point; returns its id. */
export function addCanvasArea(workspaceId: string, canvasId: string, store: CanvasViewStore, point?: Point): string | null {
  const selection = store.getState().selection
  const id = createArea(workspaceId, canvasId, point ?? viewCenter(store), selection)
  if (id) useItemGesture.getState().setEditing({ kind: 'area', id })
  return id
}
