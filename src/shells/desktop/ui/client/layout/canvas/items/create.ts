// New canvas items from the desktop canvas: areas and notes at the point its
// menu opened, else in the middle of the view, straight into editing their
// text; skills where they are dropped.

import { createArea, createNote, placeSkill } from '@client/host'
import { documentStoreFor } from '@client/document'
import { ensureSkill, type PickedSkill } from '@workspace/skills/client'
import { CANVAS_GRID_SIZE, nudgeToFree, originCentredOn, rectsOverlap, viewToCanvas, type Point, type Size } from '@workspace/canvas/contract'
import { AREA_SIZE, canvasNodeOf, canvasSpace, findArea, NOTE_SIZE, SKILL_SIZE, type CanvasSkillId, type RelationEnd } from '@workspace/document/contract'
import type { CanvasViewStore } from '../store'
import { useItemGesture } from './gesture'

/** The origin that puts a `size` box in the middle of the view. */
function centredInView(store: CanvasViewStore, size: Size): Point {
  const { containerSize, zoomLevel, viewportOffset } = store.getState()
  return originCentredOn(viewToCanvas({ x: containerSize.width / 2, y: containerSize.height / 2 }, zoomLevel, viewportOffset), size)
}

/** Adds a note, clear of what is there unless at a point; returns its id. */
export function addCanvasNote(workspaceId: string, canvasId: string, store: CanvasViewStore, point?: Point): string | null {
  const canvas = documentStoreFor(workspaceId)?.getSnapshot().canvases[canvasId]
  if (!canvas) return null
  const id = createNote(workspaceId, canvasId, point ?? nudgeToFree(canvasSpace(canvas), NOTE_SIZE, centredInView(store, NOTE_SIZE)))
  if (id) useItemGesture.getState().setEditing({ kind: 'note', id })
  return id
}

/** Adds an area around the selected nodes, else at the point; returns its id. */
export function addCanvasArea(workspaceId: string, canvasId: string, store: CanvasViewStore, point?: Point): string | null {
  const selection = store.getState().selection
  const id = createArea(workspaceId, canvasId, point ?? centredInView(store, AREA_SIZE), selection)
  if (id) useItemGesture.getState().setEditing({ kind: 'area', id })
  return id
}

/** Puts a skill on the canvas where it was dropped, installing it first if
 *  needed. Dropped on an agent or a port (`end`) it goes beside that, connected
 *  to it and clear of what is there; on another skill, into its list. `from`
 *  is the list it was dragged out of. */
export function dropCanvasSkill(workspaceId: string, canvasId: string, skill: PickedSkill, at: { point: Point; end?: RelationEnd }, from?: CanvasSkillId): boolean {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const canvas = doc?.canvases[canvasId]
  if (!doc || !canvas || !ensureSkill(workspaceId, skill)) return false
  const to = at.end
  if (!to) return placeSkill(workspaceId, canvasId, skill.name, { point: at.point }, from)
  if (to.kind === 'skill') return placeSkill(workspaceId, canvasId, skill.name, { into: to.id }, from)
  const beside = to.kind === 'panel' ? canvasNodeOf(doc, to.id)?.node.rect : to.kind === 'area' ? findArea(doc, to.id)?.area.rect : undefined
  if (!beside) return false
  const gap = 3 * CANVAS_GRID_SIZE
  // Context flows out of an area from what is inside it, else in from the left.
  let point = to.kind === 'area' && to.port === 'out'
    ? { x: beside.origin.x + beside.size.width - SKILL_SIZE.width - gap, y: beside.origin.y + gap }
    : { x: beside.origin.x - SKILL_SIZE.width - gap, y: beside.origin.y }
  const { nodes, solids } = canvasSpace(canvas)
  const taken = [...Object.values(nodes).map((node) => node.rect), ...solids]
  while (taken.some((rect) => rectsOverlap(rect, { origin: point, size: SKILL_SIZE }))) point = { x: point.x, y: point.y + SKILL_SIZE.height + CANVAS_GRID_SIZE }
  return placeSkill(workspaceId, canvasId, skill.name, { point, to }, from)
}
