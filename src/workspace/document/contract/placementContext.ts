// What a new thing on a canvas belongs to, read from the document: the area it
// stays in, what it goes beside, and what is there already for the same reason.
// The one place that turns "this is selected" (or "this panel opened it") into
// a spot, for a person on any client, an agent and the CLI alike.

import { bestSpot, grownRegions, parentArea, areaOfRect, rectCenter, rectContains, type Box, type CanvasSpace, type PlacementCandidate, type PlacementHints, type PlacementSide, type Rect, type RegionGrowth, type Size } from '@workspace/canvas/contract'
import { dockPanels } from './dock'
import { canvasItems, itemsOf } from './items'
import type { DocChange } from './ops'
import { liveRelations, placementSpace } from './relations'
import type { CanvasArea, CanvasItemKind, CanvasItemRef, CanvasModel, NodeId, PanelId, RelationEnd, WorkspaceDocument } from './schema'

/** What is placed: a panel of a type, or an item of some kind. */
export type PlacementSubject = { kind: 'panel'; type: string } | { kind: CanvasItemKind }

/** What it belongs to: the panel that opens it, or what the person has
 *  selected; an area by one of its ports for something that is to be connected
 *  there. */
export type PlacementOrigin = CanvasItemRef | RelationEnd

export interface PlacementContext {
  space: CanvasSpace
  hints: PlacementHints
}

/** The side of `a` that `b` is on; undefined for one off a corner, which is on
 *  two. */
function sideOf(a: Rect, b: Rect): PlacementSide | undefined {
  const from = rectCenter(a)
  const to = rectCenter(b)
  // By the gap between them, so wide panels above each other are above.
  const across = Math.abs(to.x - from.x) - (a.size.width + b.size.width) / 2
  const down = Math.abs(to.y - from.y) - (a.size.height + b.size.height) / 2
  if (across >= 0 && down >= 0) return undefined
  return across >= down ? (to.x >= from.x ? 'right' : 'left') : to.y >= from.y ? 'below' : 'above'
}

/** Whether all of `b` is past the `side` edge of `a`, level with it or not. */
const isPast = (a: Rect, b: Rect, side: PlacementSide): boolean =>
  side === 'right' ? b.origin.x >= a.origin.x + a.size.width : side === 'left' ? b.origin.x + b.size.width <= a.origin.x
    : side === 'below' ? b.origin.y >= a.origin.y + a.size.height : b.origin.y + b.size.height <= a.origin.y

/** The side most of `sides` name, when more than half do. */
function habit(all: readonly (PlacementSide | undefined)[], atLeast: number): PlacementSide | undefined {
  const sides = all.filter((side) => side !== undefined)
  return sides.length < atLeast ? undefined : sides.find((side) => sides.filter((other) => other === side).length * 2 > sides.length)
}

const OPPOSITE: Record<PlacementSide, PlacementSide> = { left: 'right', right: 'left', above: 'below', below: 'above' }

/**
 * Where a `subject` that belongs to `origins` may go, and what it goes
 * beside.
 *
 * - It stays in the area all of them are in, or in the area that is selected;
 *   one that is in none stays out of every area.
 * - It goes beside what it belongs to and joins the line of what is connected to
 *   that in the same way: what an agent works on, the agents it hands on to, or
 *   the notes and skills it is given. They say on which side, else the rest of
 *   the canvas does, else notes and skills go left and all else right.
 * - For one of such a line, it continues that line.
 * - An area goes beside what it belongs to, in the area around that.
 *
 * `nodes` are the canvas's own unless the caller draws others.
 */
export function placementContext(
  doc: WorkspaceDocument,
  canvas: CanvasModel,
  subject: PlacementSubject,
  origins: readonly PlacementOrigin[],
  nodes: Readonly<Record<string, Box>> = canvas.nodes,
): PlacementContext {
  const { kind } = subject
  const space = placementSpace(doc, canvas, nodes)
  const areas = Object.values(canvas.areas)
  const nodeOf = new Map<PanelId, NodeId>(Object.values(canvas.nodes).flatMap((node) => dockPanels(node.dock).map((id) => [id, node.id] as const)))
  const rectOf = (end: PlacementOrigin): Rect | undefined => end.kind === 'panel'
    ? nodes[nodeOf.get(end.id) ?? '']?.rect
    : itemsOf(canvas, end.kind)[end.id]?.rect
  const there = origins.flatMap((origin) => { const rect = rectOf(origin); return rect ? [{ origin, rect }] : [] })
  if (there.length === 0) return regionSpace(space, kind)

  // The area it stays in: the smallest one around all it belongs to.
  const chain = (area: CanvasArea | null): CanvasArea[] => {
    const out: CanvasArea[] = []
    for (let at = area; at && !out.includes(at); at = parentArea(areas, at)) out.push(at)
    return out
  }
  /** In a selected area; beside it for another area, or what flows into it. */
  const inside = (origin: PlacementOrigin) => origin.kind === 'area' && kind !== 'area' && !('port' in origin && origin.port === 'in')
  const homes = there.map(({ origin, rect }) => chain(origin.kind === 'area'
    ? (inside(origin) ? canvas.areas[origin.id] : parentArea(areas, canvas.areas[origin.id]))
    : areaOfRect(areas, rect)))
  const home = homes[0].find((area) => homes.every((other) => other.includes(area))) ?? null
  const open = chain(home).map((area) => area.rect)
  const within: PlacementContext = {
    space: { ...space, regions: open, solids: [...space.solids, ...space.regions.filter((r) => !open.includes(r))] },
    hints: { grow: true, ...(home ? { within: home.rect } : {}) },
  }

  // A selected area stands for what was put in it last.
  const isHere = (rect: Rect) => areaOfRect(areas, rect) === home
  const newest = () => {
    const node = Object.values(canvas.nodes).findLast(({ id }) => nodes[id] && isHere(nodes[id].rect))
    if (node) return dockPanels(node.dock).slice(0, 1).map((id): RelationEnd => ({ kind: 'panel', id }))
    return canvasItems(canvas).filter(({ kind: k, item }) => k !== 'area' && isHere(item.rect)).slice(-1).map(({ kind: k, item }): CanvasItemRef => ({ kind: k, id: item.id }))
  }
  const sources = there.flatMap(({ origin, rect }) => inside(origin) ? newest().map((end) => ({ origin: end, rect: rectOf(end)! })) : [{ origin, rect }])
  if (sources.length === 0) return within

  // What a panel's part is follows from the lines: agents are the panels
  // context flows into, whatever their type.
  const relations = Object.values(liveRelations(doc))
  const agentTypes = new Set<string>(relations.flatMap(({ to }) => to.kind === 'panel' ? [doc.panels[to.id].type] : []))
  type Part = 'agent' | 'work' | 'brief' | 'area'
  const partOf = (end: PlacementOrigin): Part => end.kind === 'panel' ? (agentTypes.has(doc.panels[end.id].type) ? 'agent' : 'work') : end.kind === 'area' ? 'area' : 'brief'
  const part: Part = subject.kind === 'panel' ? (agentTypes.has(subject.type) ? 'agent' : 'work') : subject.kind === 'area' ? 'area' : 'brief'
  const same = (a: PlacementOrigin, b: PlacementOrigin) => a.kind === b.kind && a.id === b.id
  /** What belongs to `end` as the new thing would: an agent hands on along the
   *  line, all else flows into what it belongs to. */
  const belonging = (end: PlacementOrigin) => relations.flatMap(({ from, to }) =>
    part === 'agent' ? (same(from, end) && partOf(to) === part ? [to] : []) : (same(to, end) && partOf(from) === part ? [from] : []))
  const rects = (ends: readonly PlacementOrigin[]) => [...new Set(ends.flatMap((end) => rectOf(end) ?? []))]
    .filter((r) => isHere(r) && !sources.some((s) => s.rect === r))
  const { origin: lead, rect } = sources[sources.length - 1]
  const others = sources.map((s) => s.rect).filter((r) => r !== rect)
  const beside = (rect: Rect, side: PlacementSide, line: readonly Rect[]): PlacementContext => {
    const kin = [...new Set([...line, ...others])].filter((r) => r !== rect)
    return { ...within, hints: { ...within.hints, from: { rect, side, ...(kin.length ? { kin } : {}) } } }
  }

  // One of a line: it goes on, seen from what the line belongs to.
  if (part !== 'agent' && partOf(lead) === part) {
    const owners = relations.flatMap((r) => same(r.from, lead) ? [r.to] : [])
    const [owner] = rects(owners)
    const side = owner && habit([sideOf(owner, rect), ...rects(owners.flatMap(belonging)).map((r) => sideOf(owner, r))], 1)
    if (side) return beside(owner, side, [rect, ...rects(owners.flatMap(belonging)).filter((r) => isPast(owner, r, side))])
    if (part === 'brief') return beside(rect, 'below', [])
  }

  const line = rects(sources.flatMap((s) => belonging(s.origin)))
  const givers = part === 'agent' ? rects(relations.flatMap((r) => same(r.to, lead) && partOf(r.from) === part ? [r.from] : [])) : []
  const side = habit(line.map((r) => sideOf(rect, r)), 1)
    // Onward from what handed on to it.
    ?? habit(givers.map((r) => { const at = sideOf(rect, r); return at && OPPOSITE[at] }), 1)
    ?? habit(relations.flatMap((r) => {
      const [at, other] = part === 'agent' ? [r.from, r.to] : [r.to, r.from]
      const [a, b] = [rectOf(at), rectOf(other)]
      return partOf(at) === 'agent' && partOf(other) === part && a && b && a !== b ? [sideOf(a, b)] : []
    }), 2)
    ?? (part === 'brief' ? 'left' : 'right')
  return beside(rect, side, line.filter((r) => isPast(rect, r, side)))
}

/** With nothing it belongs to, an area stays clear of every area; all else may
 *  go into one. */
function regionSpace(space: CanvasSpace, kind: PlacementSubject['kind']): PlacementContext {
  return kind === 'area'
    ? { space: { ...space, solids: [...space.solids, ...space.regions], regions: [] }, hints: {} }
    : { space, hints: { grow: true } }
}

/** The best spot for something nobody picks a spot for. */
export function spotFor(doc: WorkspaceDocument, canvas: CanvasModel, subject: PlacementSubject, size: Size, origins: readonly PlacementOrigin[]): PlacementCandidate {
  const { space, hints } = placementContext(doc, canvas, subject, origins)
  return bestSpot(space, size, hints, subject.kind !== 'panel')
}

/** The changes that make the room a spot needs in its area, for the batch that
 *  puts something there. */
export function growthChanges(canvas: CanvasModel, growth: RegionGrowth | undefined): DocChange[] {
  return growth ? grownRegions(growth).flatMap(({ region, to }) => {
    const area = Object.values(canvas.areas).find((a) => a.rect === region || (rectContains(a.rect, region) && rectContains(region, a.rect)))
    return area ? [{ kind: 'updateArea' as const, canvasId: canvas.id, id: area.id, patch: { rect: to } }] : []
  }) : []
}
