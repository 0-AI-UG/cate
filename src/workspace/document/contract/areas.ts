// Canvas items read from the document: which area a panel or item is in,
// and what an area holds. Membership comes from position (`workspace/canvas`
// areas), never from a stored list.

import { areaContents, areaOfRect, boundingRect, inflateRect, isWithinArea, parentArea, type Point, type Rect } from '@workspace/canvas/contract'
import { dockPanels } from './dock'
import { canvasItems, findItem, itemKey, itemPatchChange } from './items'
import type { DocChange, PlaceTarget } from './ops'
import { isCanvasDock, placementOf } from './placement'
import { panelsOnCanvas } from './selectors'
import type { AreaId, CanvasArea, CanvasId, CanvasItem, CanvasItemRef, CanvasModel, CanvasNode, CanvasNote, CanvasSkill, CanvasSkillId, NodeId, NoteId, PanelId, WorkspaceDocument, WorktreeId } from './schema'

type Doc = WorkspaceDocument

/** The size of a new area and a new note, in canvas units. */
export const AREA_SIZE = { width: 1200, height: 800 }
export const NOTE_SIZE = { width: 240, height: 160 }
/** Room an area made around nodes leaves on each side. */
const AREA_PADDING = 40

/** Where a new area goes: around `around` (canvas rects) when given, else
 *  with its top-left at `point`. */
export function newAreaRect(point: Point, around: readonly Rect[] = []): Rect {
  const box = boundingRect(around)
  return box ? inflateRect(box, AREA_PADDING) : { origin: point, size: AREA_SIZE }
}

/** Where a new note goes: its top-left at `point`. */
export function newNoteRect(point: Point): Rect {
  return { origin: point, size: NOTE_SIZE }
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

/** The palette key an item draws in, the one way every shell learns of it:
 *  its worktree's for a bound area. Color stands for a worktree only, so
 *  anything else is the default color. Resolved with `worktreeColor`. */
export function itemColorKey(doc: Pick<Doc, 'worktrees'>, { kind, item }: CanvasItem): string | undefined {
  const worktreeId = kind === 'area' ? areaWorktree(doc, item) : undefined
  return worktreeId ? doc.worktrees[worktreeId].color : undefined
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

/** The worktree work in `area` happens in: its own, else that of the innermost
 *  bound area around it. */
export function areaCheckout(doc: Doc, canvasId: CanvasId, area: CanvasArea | null): WorktreeId | undefined {
  const areas = Object.values(doc.canvases[canvasId]?.areas ?? {})
  for (let at = area; at; at = parentArea(areas, at)) {
    const worktreeId = areaWorktree(doc, at)
    if (worktreeId) return worktreeId
  }
  return undefined
}

/** The worktree that applies to a node at `rect`. */
function worktreeAtRect(doc: Doc, canvasId: CanvasId, rect: Rect): WorktreeId | undefined {
  return areaCheckout(doc, canvasId, areaOfRect(Object.values(doc.canvases[canvasId]?.areas ?? {}), rect))
}

/** The worktree of the bound area a new panel at `at` lands in: as a new canvas
 *  node, or as a tab or split of one. */
export function areaWorktreeAt(doc: Doc, at: PlaceTarget): WorktreeId | undefined {
  if (at.to === 'canvas') return worktreeAtRect(doc, at.canvasId, at.rect)
  if (at.to === 'window' || !isCanvasDock(at.dock)) return undefined
  const node = doc.canvases[at.dock.canvasId]?.nodes[at.dock.nodeId]
  return node && worktreeAtRect(doc, at.dock.canvasId, node.rect)
}

/** The worktree of the bound area a panel sits in. */
export function panelAreaWorktree(doc: Doc, panelId: PanelId): WorktreeId | undefined {
  const at = canvasNodeOf(doc, panelId)
  return at ? worktreeAtRect(doc, at.canvas.id, at.node.rect) : undefined
}

/** What a new panel at `at` takes over from another panel: nothing in a bound
 *  area, whose worktree goes first. Only a checkout a person or caller asked
 *  for outranks it. */
export function inheritedAt<T extends object>(doc: Doc, at: PlaceTarget, inherited: T): T | Record<string, never> {
  return areaWorktreeAt(doc, at) ? {} : inherited
}

/** The panels of an area that work in the area's worktree: all it holds but
 *  those of a nested area bound to another. */
export function areaWorktreePanels(doc: Doc, canvasId: CanvasId, areaId: AreaId): PanelId[] {
  const area = doc.canvases[canvasId]?.areas[areaId]
  const worktreeId = area && areaWorktree(doc, area)
  if (!worktreeId) return []
  return areaHoldings(doc, canvasId, areaId).panels.filter((panelId) => panelAreaWorktree(doc, panelId) === worktreeId)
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

/** `rect` moved `by` a distance. */
export const movedRect = ({ origin, size }: Rect, by: Point): Rect => ({ origin: { x: origin.x + by.x, y: origin.y + by.y }, size })

/** Nodes and items of one canvas: what is selected on it, or moves together. */
export interface CanvasThings {
  nodes: readonly NodeId[]
  items: readonly CanvasItemRef[]
}

/** What the areas among `items` hold. */
function heldBy(doc: Doc, canvasId: CanvasId, items: readonly CanvasItemRef[]) {
  const holdings = items.filter(({ kind }) => kind === 'area').map(({ id }) => areaHoldings(doc, canvasId, id))
  return {
    nodes: new Set(holdings.flatMap(({ nodes }) => nodes)),
    items: new Set(holdings.flatMap(({ items }) => items.map(({ kind, item }) => itemKey(kind, item.id)))),
  }
}

/** `things` with all that the areas among them hold, each once: what moves when
 *  they do. What is no longer on the canvas is left out. */
export function withHoldings(doc: Doc, canvasId: CanvasId, { nodes, items }: CanvasThings): { nodes: NodeId[]; items: CanvasItem[] } {
  const canvas = doc.canvases[canvasId]
  if (!canvas) return { nodes: [], items: [] }
  const held = heldBy(doc, canvasId, items)
  const named = new Set(items.map(({ kind, id }) => itemKey(kind, id)))
  return {
    nodes: [...new Set([...nodes, ...held.nodes])].filter((id) => canvas.nodes[id]),
    items: canvasItems(canvas).filter(({ kind, item }) => named.has(itemKey(kind, item.id)) || held.items.has(itemKey(kind, item.id))),
  }
}

/** `things` without what the areas among them hold: what gets a place of its
 *  own when they are arranged. */
export function withoutHoldings(doc: Doc, canvasId: CanvasId, { nodes, items }: CanvasThings): CanvasThings {
  const held = heldBy(doc, canvasId, items)
  return { nodes: nodes.filter((id) => !held.nodes.has(id)), items: items.filter(({ kind, id }) => !held.items.has(itemKey(kind, id))) }
}

/** The changes of moves on a canvas, each of some things `by` a distance with
 *  what the areas among them hold, for one batch. `canMoveNode` leaves pinned
 *  nodes where they are. */
export function moveChanges(
  doc: Doc,
  canvasId: CanvasId,
  moves: readonly { things: CanvasThings; by: Point }[],
  canMoveNode: (nodeId: NodeId) => boolean = () => true,
): DocChange[] {
  const real = moves.filter(({ by }) => by.x !== 0 || by.y !== 0).map(({ things, by }) => ({ ...withHoldings(doc, canvasId, things), by }))
  const changes = real.flatMap(({ items, by }) =>
    items.map(({ kind, item }) => itemPatchChange(canvasId, kind, item.id, { rect: movedRect(item.rect, by) })))
  const rects = real.flatMap(({ nodes, by }) =>
    nodes.filter(canMoveNode).map((nodeId) => ({ nodeId, rect: movedRect(doc.canvases[canvasId].nodes[nodeId].rect, by) })))
  if (rects.length) changes.push({ kind: 'setNodeRects', canvasId, rects })
  return changes
}
