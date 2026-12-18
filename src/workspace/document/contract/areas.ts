// Canvas items read from the document: which area a panel or item is in,
// and what an area holds. Membership comes from position (`workspace/canvas`
// areas), never from a stored list.

import { areaContents, areaOfRect, boundingRect, inflateRect, isWithinArea, snapToGrid, type Point, type Rect } from '@workspace/canvas/contract'
import { dockPanels } from './dock'
import { canvasItems, findItem, itemRectChange } from './items'
import type { DocChange, PlaceTarget } from './ops'
import { placementOf } from './placement'
import { panelsOnCanvas } from './selectors'
import type { AreaId, CanvasArea, CanvasId, CanvasItem, CanvasModel, CanvasNode, CanvasNote, CanvasSkill, CanvasSkillId, NodeId, NoteId, PanelId, WorkspaceDocument, WorktreeId } from './schema'

type Doc = WorkspaceDocument

/** The size of a new area, a new note and a skill, in canvas units. */
export const AREA_SIZE = { width: 1200, height: 800 }
export const NOTE_SIZE = { width: 240, height: 160 }
export const SKILL_SIZE = { width: 240, height: 40 }
/** Room an area made around nodes leaves on each side. */
const AREA_PADDING = 40

/** Where a new area goes: around `around` (canvas rects) when given, else
 *  with its top-left at `point`. */
export function newAreaRect(point: Point, around: readonly Rect[] = []): Rect {
  const box = boundingRect(around)
  return box ? inflateRect(box, AREA_PADDING) : { origin: snapToGrid(point), size: AREA_SIZE }
}

/** Where a new note goes: its top-left at `point`. */
export function newNoteRect(point: Point): Rect {
  return { origin: snapToGrid(point), size: NOTE_SIZE }
}

/** Where a new skill goes: its top-left at `point`. */
export function newSkillRect(point: Point): Rect {
  return { origin: snapToGrid(point), size: SKILL_SIZE }
}

/** The panels of the area a note is in, else of its whole canvas: whom the
 *  note can be sent to. */
export function notePanels(doc: Doc, canvasId: CanvasId, noteId: NoteId): PanelId[] {
  const canvas = doc.canvases[canvasId]
  const note = canvas?.notes[noteId]
  if (!note) return []
  const area = areaOfRect(Object.values(canvas.areas), note.rect)
  return area ? areaHoldings(doc, canvasId, area.id).panels : panelsOnCanvas(doc, canvasId)
}

/** The palette key an area draws in: its bound worktree's color, else its
 *  own (9.3). Every shell resolves it with `worktreeColor`. */
export function areaColorKey(doc: Pick<Doc, 'worktrees'>, area: CanvasArea): string | undefined {
  const worktreeId = areaWorktree(doc, area)
  return (worktreeId ? doc.worktrees[worktreeId].color : undefined) ?? area.color
}

/** The canvas node a panel is a tab of, or null for a panel not on a canvas. */
export function canvasNodeOf(doc: Doc, panelId: PanelId): { canvas: CanvasModel; node: CanvasNode } | null {
  const placement = placementOf(doc, panelId)
  if (placement?.kind !== 'node') return null
  const canvas = doc.canvases[placement.dock.canvasId]
  return { canvas, node: canvas.nodes[placement.dock.nodeId] }
}

/** The area a panel sits in (its node's center), or null. */
export function areaOfPanel(doc: Doc, panelId: PanelId): { canvasId: CanvasId; area: CanvasArea } | null {
  const at = canvasNodeOf(doc, panelId)
  const area = at ? areaOfRect(Object.values(at.canvas.areas), at.node.rect) : null
  return at && area ? { canvasId: at.canvas.id, area } : null
}

/** An area by id, on whichever canvas holds it. */
export function findArea(doc: Pick<Doc, 'canvases'>, areaId: AreaId): { canvasId: CanvasId; area: CanvasArea } | null {
  const found = findItem(doc, 'area', areaId)
  return found && { canvasId: found.canvasId, area: found.item }
}

/** A note by id, on whichever canvas holds it. */
export function findNote(doc: Pick<Doc, 'canvases'>, noteId: NoteId): CanvasNote | null {
  return findItem(doc, 'note', noteId)?.item ?? null
}

/** A skill by id, on whichever canvas holds it. */
export function findSkill(doc: Pick<Doc, 'canvases'>, id: CanvasSkillId): CanvasSkill | null {
  return findItem(doc, 'skill', id)?.item ?? null
}

/** The worktree an area is bound to, while that worktree exists. */
export function areaWorktree(doc: Pick<Doc, 'worktrees'>, area: CanvasArea): WorktreeId | undefined {
  return area.worktreeId && doc.worktrees[area.worktreeId] ? area.worktreeId : undefined
}

/** The worktree of the bound area a new canvas node at `at` lands in. */
export function areaWorktreeAt(doc: Doc, at: PlaceTarget): WorktreeId | undefined {
  if (at.to !== 'canvas') return undefined
  const area = areaOfRect(Object.values(doc.canvases[at.canvasId]?.areas ?? {}), at.rect)
  return area ? areaWorktree(doc, area) : undefined
}

export interface AreaHoldings {
  nodes: NodeId[]
  panels: PanelId[]
  /** The canvas items in it, nested areas among them. */
  items: CanvasItem[]
}

/** What an area holds, through nested areas. Empty for an unknown area. */
export function areaHoldings(doc: Doc, canvasId: CanvasId, areaId: AreaId): AreaHoldings {
  const canvas = doc.canvases[canvasId]
  if (!canvas?.areas[areaId]) return { nodes: [], panels: [], items: [] }
  const areas = Object.values(canvas.areas)
  const { items: nodes, areas: nested } = areaContents(areas, areaId, Object.values(canvas.nodes))
  return {
    nodes: nodes.map((node) => node.id),
    panels: nodes.flatMap((node) => dockPanels(node.dock)),
    items: canvasItems(canvas).filter(({ kind, item }) => kind === 'area'
      ? nested.some((area) => area.id === item.id)
      : isWithinArea(areas, areaOfRect(areas, item.rect), areaId)),
  }
}

const shifted = (r: Rect, dx: number, dy: number): Rect => ({ origin: { x: r.origin.x + dx, y: r.origin.y + dy }, size: r.size })

/** The changes that move an area by `delta` with what it holds, as one batch.
 *  `canMoveNode` leaves pinned nodes where they are. Empty for an unknown area
 *  or no movement. */
export function moveAreaChanges(
  doc: Doc,
  canvasId: CanvasId,
  areaId: AreaId,
  delta: { x: number; y: number },
  canMoveNode: (nodeId: NodeId) => boolean = () => true,
): DocChange[] {
  const canvas = doc.canvases[canvasId]
  const area = canvas?.areas[areaId]
  if (!area || (delta.x === 0 && delta.y === 0)) return []
  const held = areaHoldings(doc, canvasId, areaId)
  const changes = [{ kind: 'area' as const, item: area }, ...held.items]
    .map(({ kind, item }) => itemRectChange(canvasId, kind, item.id, shifted(item.rect, delta.x, delta.y)))
  const rects = held.nodes.filter(canMoveNode).map((nodeId) => ({ nodeId, rect: shifted(canvas.nodes[nodeId].rect, delta.x, delta.y) }))
  if (rects.length) changes.push({ kind: 'setNodeRects', canvasId, rects })
  return changes
}
