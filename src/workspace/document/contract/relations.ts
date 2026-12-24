// Relations as the document holds them: their ends, the
// one way to tell ends apart, and the curve every client draws.

import { areaOfRect, areaPortRect, curvePoints, isWithinArea, panelConnectionCurve, type Box, type CanvasSpace, type PanelConnectionCurve, type Point, type Rect } from '@workspace/canvas/contract'
import { canvasNodeOf, findArea } from './areas'
import { canvasSpace, findItem, itemKey, itemsOf } from './items'
import type { AreaId, CanvasItemKind, CanvasModel, PanelId, Relation, RelationEnd, WorkspaceDocument } from './schema'

export const panelEnd = (id: PanelId): RelationEnd => ({ kind: 'panel', id })

/** One key per end: a note's or a skill's is its `itemKey`, an area's two
 *  ports are two ends. */
export function relationEndKey(end: RelationEnd): string {
  if (end.kind === 'panel') return `panel:${end.id}`
  return end.kind === 'area' ? `${itemKey('area', end.id)}:${end.port}` : itemKey(end.kind, end.id)
}

export function sameRelationEnd(a: RelationEnd, b: RelationEnd): boolean {
  return relationEndKey(a) === relationEndKey(b)
}

export function relationEndExists(doc: Pick<WorkspaceDocument, 'panels' | 'canvases'>, end: RelationEnd): boolean {
  return end.kind === 'panel' ? !!doc.panels[end.id] : !!findItem(doc, end.kind, end.id)
}

/** One key per pair of ends and direction: the document holds one relation
 *  per key. */
export function relationPairKey({ from, to }: Pick<Relation, 'from' | 'to'>): string {
  return `${relationEndKey(from)} ${relationEndKey(to)}`
}

/** Whether context can flow into an end of each kind in any document. Which
 *  panels take it follows from their type, which the document does not know:
 *  `newRelationProblem` (`workspace/relations`) adds that. */
const RECEIVES: Record<RelationEnd['kind'], boolean> = { panel: true, note: false, skill: false, area: true }

/** What is wrong with a relation's ends in `doc`: an end that does not exist
 *  (`gone`), or ends that cannot be related in any document. */
export function relationProblem(doc: Pick<WorkspaceDocument, 'panels' | 'canvases'>, { from, to }: Pick<Relation, 'from' | 'to'>): { code: 'gone' | 'rejected'; message: string } | null {
  const missing = [from, to].find((end) => !relationEndExists(doc, end))
  if (missing) return { code: 'gone', message: `${missing.kind} ${missing.id} is gone` }
  if (from.kind === to.kind && from.id === to.id) return { code: 'rejected', message: `a ${from.kind} cannot relate to itself` }
  if (!RECEIVES[to.kind]) return { code: 'rejected', message: `nothing flows into a ${to.kind}` }
  return null
}

/** The relations left once what some of them ended at is gone; the same
 *  object when all are. */
export function liveRelations(doc: WorkspaceDocument): WorkspaceDocument['relations'] {
  const entries = Object.entries(doc.relations)
  const live = entries.filter(([, { from, to }]) => relationEndExists(doc, from) && relationEndExists(doc, to))
  return live.length === entries.length ? doc.relations : Object.fromEntries(live)
}

/** Whether what `end` names is in the area, through nested areas: the one
 *  rule of `workspace/canvas` areas, not a test of its own. */
export function endInsideArea(doc: WorkspaceDocument, end: RelationEnd, areaId: AreaId): boolean {
  const found = findArea(doc, areaId)
  if (!found || (end.kind === 'area' && end.id === areaId)) return false
  const canvas = doc.canvases[found.canvasId]
  const at = end.kind === 'panel' ? canvasNodeOf(doc, end.id) : null
  const rect = end.kind === 'panel' ? (at?.canvas.id === canvas.id ? at.node.rect : undefined)
    : itemsOf(canvas, end.kind)[end.id]?.rect
  if (!rect) return false
  const areas = Object.values(canvas.areas)
  return isWithinArea(areas, end.kind === 'area' ? canvas.areas[end.id] : areaOfRect(areas, rect), areaId)
}

/** Where a canvas shows what relations end at (a client's previews included);
 *  undefined for what it does not show. */
export interface RelationRects {
  panel(id: PanelId): Rect | undefined
  item(kind: CanvasItemKind, id: string): Rect | undefined
}

function endRect(end: RelationEnd, rects: RelationRects): Rect | undefined {
  if (end.kind === 'panel') return rects.panel(end.id)
  const rect = rects.item(end.kind, end.id)
  return rect && end.kind === 'area' ? areaPortRect(rect, end.port) : rect
}

/** How far apart the two curves of ends related both ways pass, in canvas
 *  units from the straight one. */
const PAIR_BEND = 24

/** A relation's curve. Context flows through an area port from left to right,
 *  so a line enters it from the left and leaves it to the right. `paired`:
 *  another relation goes the other way between the same ends. */
export function relationCurve(relation: Relation, rects: RelationRects, paired = false): PanelConnectionCurve | null {
  const from = endRect(relation.from, rects)
  const to = endRect(relation.to, rects)
  if (!from || !to) return null
  const draw = (waypoint?: Point) => panelConnectionCurve(from, to,
    relation.from.kind === 'area' ? 'right' : relation.fromSide, relation.to.kind === 'area' ? 'left' : relation.toSide, waypoint)
  const curve = draw(relation.waypoint)
  if (!curve || !paired || relation.waypoint) return curve
  const { x: tipX, y: tipY } = curve.arrow[0]
  const dx = tipX - curve.start.x
  const dy = tipY - curve.start.y
  const length = Math.hypot(dx, dy) || 1
  return draw({ x: curve.midpoint.x - (dy / length) * PAIR_BEND, y: curve.midpoint.y + (dx / length) * PAIR_BEND })
}

/** The relations whose ends another relation joins the other way round. */
export function pairedRelations(relations: Iterable<Relation>): Set<string> {
  const all = [...relations]
  const keys = new Set(all.map(relationPairKey))
  return new Set(all.filter(({ from, to }) => keys.has(relationPairKey({ from: to, to: from }))).map((relation) => relation.id))
}

/** `canvasSpace` of a canvas in its document, with the lines drawn on it. */
export function placementSpace(doc: WorkspaceDocument, canvas: CanvasModel, nodes: Readonly<Record<string, Box>> = canvas.nodes): CanvasSpace {
  const relations = Object.values(liveRelations(doc))
  const paired = pairedRelations(relations)
  const rects: RelationRects = {
    panel: (id) => {
      const at = canvasNodeOf(doc, id)
      return at?.canvas.id === canvas.id ? nodes[at.node.id]?.rect : undefined
    },
    item: (kind, id) => itemsOf(canvas, kind)[id]?.rect,
  }
  const lines = relations.flatMap((relation) => {
    const curve = relationCurve(relation, rects, paired.has(relation.id))
    return curve ? curvePoints(curve) : []
  })
  return { ...canvasSpace(canvas, nodes), lines }
}
