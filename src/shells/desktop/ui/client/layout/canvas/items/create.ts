// New canvas items from the desktop canvas: at the point its menu opened,
// else in the middle of the view; areas and notes go straight into editing
// their text.

import { createArea, createNote, createSkill } from '@client/host'
import { documentStoreFor } from '@client/document'
import { ensureSkill, type PickedSkill } from '@workspace/skills/client'
import { CANVAS_GRID_SIZE, rectsOverlap, viewToCanvas, type Point, type Rect } from '@workspace/canvas/contract'
import { canvasNodeOf, findArea, SKILL_SIZE, type RelationEnd } from '@workspace/document/contract'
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

/** Puts a skill on the canvas, installing it first if needed; returns its id.
 *  Without a point it goes to the middle of the view, or beside what it is
 *  connected to, clear of what is there. */
export function addCanvasSkill(workspaceId: string, canvasId: string, store: CanvasViewStore, skill: PickedSkill, at: { point?: Point; to?: RelationEnd } = {}): string | null {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const canvas = doc?.canvases[canvasId]
  if (!doc || !canvas || !ensureSkill(workspaceId, skill)) return null
  let point = at.point
  if (!point) {
    const { to } = at
    const beside = to?.kind === 'panel' ? canvasNodeOf(doc, to.id)?.node.rect : to?.kind === 'area' ? findArea(doc, to.id)?.area.rect : undefined
    const gap = 3 * CANVAS_GRID_SIZE
    const center = viewCenter(store)
    if (!beside) point = { x: center.x - SKILL_SIZE.width / 2, y: center.y - SKILL_SIZE.height / 2 }
    // Context flows out of an area from what is inside it, else in from the left.
    else if (to?.kind === 'area' && to.port === 'out') point = { x: beside.origin.x + beside.size.width - SKILL_SIZE.width - gap, y: beside.origin.y + gap }
    else point = { x: beside.origin.x - SKILL_SIZE.width - gap, y: beside.origin.y }
    const taken = [canvas.nodes, canvas.notes, canvas.skills].flatMap((items) => Object.values<{ rect: Rect }>(items).map(({ rect }) => rect))
    while (taken.some((rect) => rectsOverlap(rect, { origin: point!, size: SKILL_SIZE }))) point = { x: point.x, y: point.y + SKILL_SIZE.height + CANVAS_GRID_SIZE }
  }
  return createSkill(workspaceId, canvasId, point, skill.name, at.to)
}
