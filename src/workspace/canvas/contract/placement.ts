// Where something new goes on a canvas: what the canvas holds in, spots out.
// Three steps, the same for every caller: rules say which spots are allowed
// (clear of everything, in the area it belongs to), the spots continue the rows
// and sizes that are there, and they are ranked: by the learned model
// (placementModel.ts) for something that belongs to a thing on the canvas, by
// distance to where the person looks otherwise. The newest node is the last one
// in the record (records keep insertion order).

import type { Box, Point, Rect, Size } from './geometry'
import {
  boundingRect,
  CANVAS_GRID_SIZE,
  inflateRect,
  originCentredOn,
  rectCenter,
  rectContains,
  rectHolds,
  rectsOverlap,
  snapScalar,
  snapToGrid,
  viewToCanvas,
} from './geometry'
import { rateSpot, type PlacementSide, type PlacementSource } from './placementModel'

type Nodes = Readonly<Record<string, Box>>

/** What a canvas holds, as placement sees it (`canvasSpace` of the document
 *  contract builds it, so every caller counts the same things). */
export interface CanvasSpace {
  /** Spots line up with these and take their size from them. */
  nodes: Nodes
  /** Other things that take their place (notes, skills): kept clear of, never
   *  lined up with. */
  solids: readonly Rect[]
  /** Regions nodes lie in (areas): a spot Cate picks is inside one or outside
   *  it, never across its edge. One a person points at may be. */
  regions: readonly Rect[]
  /** Points along the lines drawn between things: a spot Cate picks covers one
   *  only when there is no other near. */
  lines?: readonly Point[]
}

/** The room a region's name takes along its top, inside it. */
export const REGION_HEADER = 36

/** A region's edges, as lines nothing may lie across. The top one is as thick
 *  as the header needs beyond the `gap` a spot keeps anyway. */
function edges({ origin: { x, y }, size: { width, height } }: Rect, gap: number): Rect[] {
  const line = (x: number, y: number, width: number, height: number): Rect => ({ origin: { x, y }, size: { width, height } })
  return [line(x, y, width, Math.max(0, REGION_HEADER - gap)), line(x, y + height, width, 0), line(x, y, 0, height), line(x + width, y, 0, height)]
}

const nodeRects = (nodes: Nodes): Rect[] => Object.values(nodes).map((node) => node.rect)

/** What a spot Cate picks stays clear of. */
const blockers = (space: CanvasSpace, gap: number): Rect[] => [...nodeRects(space.nodes), ...space.solids, ...space.regions.flatMap((r) => edges(r, gap))]

export interface Viewport {
  offset: Point
  zoom: number
  containerSize: Size
}

/** A recommended spot for a new node, surfaced as a numbered, clickable "ghost".
 *  Best first; the on-screen number is the array index + 1. */
export interface PlacementCandidate {
  /** Canvas-space top-left, aligned to neighboring edges when available. */
  point: Point
  /** The size the ghost (and resulting node) would have. */
  size: Size
  /** The spot is in `region` once that is as large as `to`: whoever takes it
   *  resizes the region first. */
  grows?: RegionGrowth
}

export interface RegionGrowth {
  region: Rect
  to: Rect
  /** The regions around it that have to grow too, from the inside out. */
  around?: { region: Rect; to: Rect }[]
}

/** Every region a growth resizes, from the inside out. */
export const grownRegions = ({ region, to, around = [] }: RegionGrowth): { region: Rect; to: Rect }[] => [{ region, to }, ...around]

/** What a new thing belongs to. */
export interface PlacementHints {
  /** It belongs to what is there, and goes beside it. */
  from?: PlacementSource
  /** It goes into this region, one of the space's: nowhere else while there is
   *  room, or room to grow. */
  within?: Rect
  /** A full region may grow for it (`PlacementCandidate.grows`). */
  grow?: boolean
}

/** The most spots there are to pick among. */
export const MAX_SPOTS = 6

/** Where a new node goes: straight to a spot, or a choice among spots. */
export type PlacementPlan =
  | ({ kind: 'place' } & PlacementCandidate)
  | { kind: 'pick'; candidates: PlacementCandidate[] }

export interface PlacementPlanOptions extends PlacementHints {
  /** The node the person works in; spots pack around it. */
  focusedNodeId?: string | null
  /** Canvas point (the pointer) that ranks the spots. */
  anchor?: Point | null
  /** How many spots the person picks among (default `MAX_SPOTS`). With 1 the
   *  best one is taken; with 0 none is recommended. */
  spots?: number
  /** Every spot has the size asked for (a note, an area), instead of that of
   *  the nodes beside it (a panel). */
  fixedSize?: boolean
}

/**
 * How every client places a new node of `size`. A canvas without nodes has
 * nothing to choose between: the node goes centred where the person is
 * looking, or to the nearest free spot.
 * Otherwise the person picks among the recommended spots or, with only one
 * asked for, it goes to the best of them. Each point is final: apply it as is.
 */
export function planPlacement(space: CanvasSpace, size: Size, viewport: Viewport, options: PlacementPlanOptions = {}): PlacementPlan {
  const focused = options.focusedNodeId ?? null
  if (Object.keys(space.nodes).length === 0 && !options.from && !options.within) {
    const { offset, zoom, containerSize } = viewport
    const centred = containerSize.width > 0 && containerSize.height > 0
      ? originCentredOn(viewToCanvas({ x: containerSize.width / 2, y: containerSize.height / 2 }, zoom, offset), size)
      : undefined
    return { kind: 'place', point: findFreePosition(space, focused, size, centred), size }
  }
  const spots = options.spots ?? MAX_SPOTS
  if (spots === 0) return { kind: 'pick', candidates: [] }
  const candidates = recommendPlacements(space, focused, size, viewport, options.anchor ?? null, undefined, options.fixedSize, options)
  return spots === 1 ? { kind: 'place', ...candidates[0] } : { kind: 'pick', candidates: candidates.slice(0, spots) }
}

/** The spot the picker would offer first, for something that belongs to a
 *  thing on the canvas and that nobody picks a spot for. */
export function bestSpot(space: CanvasSpace, size: Size, hints: PlacementHints, fixedSize = false): PlacementCandidate {
  const looking = hints.within ?? hints.from?.rect ?? nodeRects(space.nodes).at(-1)
  const { origin, size: seen } = looking ? inflateRect(looking, Math.max(size.width, size.height)) : { origin: { x: 0, y: 0 }, size: { width: 0, height: 0 } }
  return recommendPlacements(space, null, size, { zoom: 1, offset: { x: -origin.x, y: -origin.y }, containerSize: seen }, null, undefined, fixedSize, hints)[0]
}

/** The rect of a new node nobody picks a spot for, whoever opens it: at
 *  `position` (the nearest free spot to it unless `exact`), else the spot the
 *  picker would offer first with the node `besideId` (else the newest) in the
 *  middle of the view, on `side` of it when it opened the new one. */
export function newNodeRect(
  space: CanvasSpace,
  size: Size,
  { besideId = null, side, position, exact }: { besideId?: string | null; side?: PlacementSide; position?: Point; exact?: boolean } = {},
): Rect {
  const { nodes } = space
  if (position) return { origin: exact ? position : nudgeToFree(space, size, position), size }
  const id = besideId && nodes[besideId] ? besideId : Object.keys(nodes).at(-1)
  if (!id) return { origin: findFreePosition(space, null, size), size }
  const { origin, size: beside } = nodes[id].rect
  const around = { x: 2 * (size.width + PLACEMENT_GAP), y: 2 * (size.height + PLACEMENT_GAP) }
  const viewport: Viewport = {
    zoom: 1,
    offset: { x: around.x - origin.x, y: around.y - origin.y },
    containerSize: { width: beside.width + 2 * around.x, height: beside.height + 2 * around.y },
  }
  const from = side && id === besideId ? { rect: nodes[id].rect, side } : undefined
  const best = recommendPlacements(space, id, size, viewport, null, undefined, false, { from })[0]
  return { origin: best.point, size: best.size }
}

/**
 * Find a free position for something new that overlaps nothing on the canvas:
 * `preferred` when it is free. Else, from the reference (the focused node, else
 * the most recently created one, else the preferred spot; or `beside`) search outward
 * in all four cardinal directions, jumping past obstacles along each ray, and
 * return the slot whose center is closest to the reference's center.
 */
export function findFreePosition(
  space: CanvasSpace,
  focusedNodeId: string | null,
  defaultSize: Size,
  preferred?: Point,
  beside?: Rect,
): Point {
  const { nodes } = space
  const gap = PLACEMENT_GAP
  const taken = blockers(space, gap)
  const grid = CANVAS_GRID_SIZE
  const snap = (v: number) => snapScalar(v, grid)
  const overlaps = (p: Point) => {
    const rect = { origin: p, size: defaultSize }
    return taken.find((other) => rectsOverlap(other, rect))
  }

  const node = beside ? { rect: beside } : (focusedNodeId && nodes[focusedNodeId]) || Object.values(nodes).at(-1)
  // With nothing to line up with, the preferred spot is taken as it is.
  const start = node ? preferred && { x: snap(preferred.x), y: snap(preferred.y) } : preferred ?? { x: 100, y: 100 }
  if (start && !overlaps(start)) return start
  const ref: Rect = node ? node.rect : { origin: start!, size: defaultSize }

  const directions: Array<{ dx: -1 | 0 | 1; dy: -1 | 0 | 1 }> = [
    { dx: 1, dy: 0 },
    { dx: -1, dy: 0 },
    { dx: 0, dy: 1 },
    { dx: 0, dy: -1 },
  ]

  const slotInDirection = (dir: { dx: number; dy: number }): Point | null => {
    let p: Point
    if (dir.dx > 0) p = { x: ref.origin.x + ref.size.width + gap, y: ref.origin.y }
    else if (dir.dx < 0) p = { x: ref.origin.x - defaultSize.width - gap, y: ref.origin.y }
    else if (dir.dy > 0) p = { x: ref.origin.x, y: ref.origin.y + ref.size.height + gap }
    else p = { x: ref.origin.x, y: ref.origin.y - defaultSize.height - gap }

    for (let i = 0; i < 200; i++) {
      const obstacle = overlaps(p)
      if (!obstacle) return p
      if (dir.dx > 0) p = { x: obstacle.origin.x + obstacle.size.width + gap, y: p.y }
      else if (dir.dx < 0) p = { x: obstacle.origin.x - defaultSize.width - gap, y: p.y }
      else if (dir.dy > 0) p = { x: p.x, y: obstacle.origin.y + obstacle.size.height + gap }
      else p = { x: p.x, y: obstacle.origin.y - defaultSize.height - gap }
    }
    return null
  }

  const refCenter = {
    x: ref.origin.x + ref.size.width / 2,
    y: ref.origin.y + ref.size.height / 2,
  }
  let best: Point | null = null
  let bestDist = Infinity
  for (const dir of directions) {
    const slot = slotInDirection(dir)
    if (!slot) continue
    const cx = slot.x + defaultSize.width / 2
    const cy = slot.y + defaultSize.height / 2
    const dist = Math.hypot(cx - refCenter.x, cy - refCenter.y)
    if (dist < bestDist) {
      bestDist = dist
      best = slot
    }
  }

  if (best) return { x: snap(best.x), y: snap(best.y) }

  // Fallback: stack below everything, aligned with the reference.
  const maxBottom = Math.max(...taken.map((r) => r.origin.y + r.size.height))
  return { x: snap(ref.origin.x), y: snap(maxBottom + gap) }
}

/** Default canvas-space gutter. Recommendations can reuse tighter local spacing. */
export const PLACEMENT_GAP = 40
/** A recommendation is never smaller than MIN (a gap tighter than this is pruned,
 *  so it gets no recommendation) and, when it mirrors a large neighbor, never
 *  larger than MAX (a huge neighbor doesn't yield an enormous panel). The
 *  MIN height is that of a dock pane (client/host's MIN_PANE_SIZE). */
const PLACEMENT_MIN_W = 280
const PLACEMENT_MIN_H = 220
const PLACEMENT_MAX_W = 1400
const PLACEMENT_MAX_H = 900
const EPS = 1
const SNAP_TOL = PLACEMENT_GAP / 2
const FIT_TOL = CANVAS_GRID_SIZE // one grid step of allowed shortfall
// Grow-to-fill only offers a gap this big or larger, so an empty gap that doesn't
// match a neighbor still gets used without producing a thin sliver. Tuning values
// (the dev viz, Cmd/Ctrl+Shift+G, is the tool for adjusting them).
const USEFUL_MIN_W = 400
const USEFUL_MIN_H = 340
// A grown-to-fill gap is only offered if its shape stays near the panel's natural
// aspect ratio — a narrow/tall or wide/flat gap would fill into an awkward tile.
// (Mirror tiles match a real window's shape, so they're exempt.) Tunable via the viz.
const FILL_AR_FACTOR = 1.6

/** Reuse tight spacing from the nearest aligned pair. Large empty areas are
 *  not evidence of a gutter; without a nearby pair use the default spacing. */
function localPlacementGap(boxes: readonly Box[], at: Point): number {
  const nodes = boxes.map((b) => b.rect)
  let gap = PLACEMENT_GAP
  let nearest = Infinity
  for (let i = 0; i < nodes.length; i++) {
    const a = nodes[i]
    for (const b of nodes.slice(i + 1)) {
      const horizontal = Math.abs(a.origin.y - b.origin.y) <= EPS &&
        Math.abs(a.size.height - b.size.height) <= EPS
      const vertical = Math.abs(a.origin.x - b.origin.x) <= EPS &&
        Math.abs(a.size.width - b.size.width) <= EPS
      const spacing = horizontal
        ? Math.max(a.origin.x, b.origin.x) - Math.min(a.origin.x + a.size.width, b.origin.x + b.size.width)
        : vertical
          ? Math.max(a.origin.y, b.origin.y) - Math.min(a.origin.y + a.size.height, b.origin.y + b.size.height)
          : 0
      if (spacing <= 0 || spacing > PLACEMENT_GAP) continue
      const distance = Math.min(...[a, b].map((n) => Math.hypot(
        n.origin.x + n.size.width / 2 - at.x,
        n.origin.y + n.size.height / 2 - at.y,
      )))
      if (distance < nearest || (distance === nearest && spacing < gap)) {
        nearest = distance
        gap = spacing
      }
    }
  }
  return gap
}

/** Sorted, deduped alignment lines implied by the existing windows: each edge plus
 *  edge ± gap, so a new panel can land on a shared column/row or exactly one gap away. */
export function deriveGuides(
  nodes: Nodes,
  gap: number,
): { xs: number[]; ys: number[] } {
  const xs = new Set<number>()
  const ys = new Set<number>()
  for (const { rect: n } of Object.values(nodes)) {
    const l = n.origin.x, r = n.origin.x + n.size.width
    const t = n.origin.y, b = n.origin.y + n.size.height
    for (const x of [l, r]) { xs.add(x); xs.add(x + gap); xs.add(x - gap) }
    for (const y of [t, b]) { ys.add(y); ys.add(y + gap); ys.add(y - gap) }
  }
  return {
    xs: [...xs].sort((a, b) => a - b),
    ys: [...ys].sort((a, b) => a - b),
  }
}

/** Original size of the window adjacent to `f` (touching any one of its four sides
 *  with a positive shared run) that has the LONGEST shared run along its touching
 *  edge; tie-broken by the neighbor center nearest `rankAt` along that run's axis.
 *  Returns the ORIGINAL size (inflated minus the gap on both sides), or null when
 *  nothing is adjacent. Used to mirror a neighbor's size onto a new panel. */
export function matchedNeighborSize(f: Rect, inflated: Rect[], gap: number, rankAt: Point): Size | null {
  const fL = f.origin.x, fR = fL + f.size.width, fT = f.origin.y, fB = fT + f.size.height
  let bestRun = 0, bestDist = Infinity, best: Size | null = null
  for (const o of inflated) {
    const oL = o.origin.x, oR = oL + o.size.width, oT = o.origin.y, oB = oT + o.size.height
    const vAdjacent = Math.abs(oB - fT) <= EPS || Math.abs(oT - fB) <= EPS // above/below → horizontal run
    const hAdjacent = Math.abs(oR - fL) <= EPS || Math.abs(oL - fR) <= EPS // left/right → vertical run
    let run = 0, dist = 0
    if (vAdjacent) {
      run = Math.min(oR, fR) - Math.max(oL, fL)
      dist = Math.abs((oL + oR) / 2 - rankAt.x)
    } else if (hAdjacent) {
      run = Math.min(oB, fB) - Math.max(oT, fT)
      dist = Math.abs((oT + oB) / 2 - rankAt.y)
    } else {
      continue
    }
    if (run <= EPS) continue
    if (run > bestRun + EPS || (Math.abs(run - bestRun) <= EPS && dist < bestDist)) {
      bestRun = run; bestDist = dist
      best = { width: oR - oL - 2 * gap, height: oB - oT - 2 * gap }
    }
  }
  return best
}

/** Snap the low edge of a fixed-size span to the nearest alignment guide (via either
 *  edge) when within `tol`; otherwise snap the low edge to the grid. */
export function snapAxis(lo: number, size: number, guides: number[], tol: number, grid: number): number {
  let best = Math.round(lo / grid) * grid
  let bestErr = tol
  const hi = lo + size
  for (const g of guides) {
    const eLo = Math.abs(g - lo)
    if (eLo < bestErr) { bestErr = eLo; best = g }
    const eHi = Math.abs(g - hi)
    if (eHi < bestErr) { bestErr = eHi; best = g - size }
  }
  return best
}
/** Split free rect `f` by obstacle `obs` into up to four maximal remainder slabs
 *  (left / right / above / below). Returns `[f]` if they don't overlap. The slabs
 *  overlap at the corners — that's correct for maximal rectangles; the packer
 *  carves placed ghosts out the same way. */
function splitFree(f: Rect, obs: Rect): Rect[] {
  if (!rectsOverlap(f, obs)) return [f]
  const fL = f.origin.x, fT = f.origin.y, fR = fL + f.size.width, fB = fT + f.size.height
  const oL = obs.origin.x, oT = obs.origin.y, oR = oL + obs.size.width, oB = oT + obs.size.height
  const out: Rect[] = []
  if (oL > fL) out.push({ origin: { x: fL, y: fT }, size: { width: oL - fL, height: f.size.height } })
  if (oR < fR) out.push({ origin: { x: oR, y: fT }, size: { width: fR - oR, height: f.size.height } })
  if (oT > fT) out.push({ origin: { x: fL, y: fT }, size: { width: f.size.width, height: oT - fT } })
  if (oB < fB) out.push({ origin: { x: fL, y: oB }, size: { width: f.size.width, height: fB - oB } })
  return out
}

/** Drop too-small (< `min`) and subsumed rects from a free-rect list, and
 *  cap the count for speed. */
function pruneFreeRects(rects: Rect[], min: Size): Rect[] {
  const out: Rect[] = []
  for (const r of rects) {
    if (r.size.width < min.width || r.size.height < min.height) continue
    if (out.some((o) => rectContains(o, r))) continue
    for (let i = out.length - 1; i >= 0; i--) if (rectContains(r, out[i])) out.splice(i, 1)
    out.push(r)
    if (out.length >= 80) break
  }
  return out
}

/** Decompose `area` minus `obstacles` into its maximal empty rectangles (each at
 *  least `min` in size). Obstacles should already be inflated by the gap so
 *  every emitted rect keeps its clearance. */
function freeRectangles(area: Rect, obstacles: Rect[], min: Size): Rect[] {
  let free: Rect[] = [area]
  for (const obs of obstacles) free = pruneFreeRects(free.flatMap((f) => splitFree(f, obs)), min)
  return free
}

/** What covering a line costs where distance ranks: a spot this much further
 *  away is better. */
const LINE_COST = 400
/** What ranks last however good it is otherwise: out of view, out of the
 *  region the person works in. */
const OUT_OF_VIEW = 1e9
const OUT_OF_REGION = 1e6
/** What another choice on the same side of what it belongs to costs, in the
 *  model's units: people go every way, so the choices do too. */
const SAME_SIDE = 3

/** The side of `from` a spot is past, corners as sides of their own. */
const sideKey = (from: Rect, r: Rect): string => [
  r.origin.x >= from.origin.x + from.size.width ? 1 : r.origin.x + r.size.width <= from.origin.x ? -1 : 0,
  r.origin.y >= from.origin.y + from.size.height ? 1 : r.origin.y + r.size.height <= from.origin.y ? -1 : 0,
].join()

const spotRect = ({ point, size }: PlacementCandidate): Rect => ({ origin: point, size })
const isPanelSize = ({ width, height }: Size): boolean =>
  width >= PLACEMENT_MIN_W && width <= PLACEMENT_MAX_W && height >= PLACEMENT_MIN_H && height <= PLACEMENT_MAX_H

/** What a new thing can go beside, lined up with its top left. A panel takes
 *  the size of one it lines up with, if that is a panel's. */
interface Neighbor {
  rect: Rect
  mirrored: boolean
}

/** The spots right beside a neighbor that are free (in `f`). */
function spotsBeside(f: Rect, neighbors: readonly Neighbor[], size: Size, fixedSize: boolean, gap: number): PlacementCandidate[] {
  return neighbors.flatMap(({ rect: { origin: { x, y }, size: beside }, mirrored }) => {
    if (!fixedSize && mirrored && !isPanelSize(beside)) return []
    const own = fixedSize || !mirrored ? size : beside
    return [
      { x: x + beside.width + gap, y },
      { x: x - own.width - gap, y },
      { x, y: y + beside.height + gap },
      { x, y: y - own.height - gap },
    ].map((point) => ({ point, size: own })).filter((spot) => rectContains(f, spotRect(spot)))
  })
}

/** The spot in a free rect nothing lines up with: a neighbor's size where it
 *  fits, else the whole gap when that is useful and not an awkward shape, else
 *  the size asked for; as near to `rankAt` as it goes. */
function spotInGap(
  f: Rect,
  { neighbors, size, fixedSize, gap, rankAt, guides }: { neighbors: readonly Neighbor[]; size: Size; fixedSize: boolean; gap: number; rankAt: Point; guides: { xs: number[]; ys: number[] } },
): PlacementCandidate | null {
  const clamp = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, v))
  const { width: availW, height: availH } = f.size
  const mirrored = neighbors.filter((n) => n.mirrored).map((n) => inflateRect(n.rect, gap))
  const neighbor = fixedSize ? null : matchedNeighborSize(f, mirrored, gap, rankAt)
  let want = size
  if (neighbor && availW >= neighbor.width - FIT_TOL && availH >= neighbor.height - FIT_TOL) want = neighbor
  else if (neighbor) {
    if (availW < USEFUL_MIN_W || availH < USEFUL_MIN_H) return null
    want = f.size
  } else if (availW < size.width - FIT_TOL || availH < size.height - FIT_TOL) return null
  const own = fixedSize ? size : {
    width: clamp(want.width, PLACEMENT_MIN_W, Math.min(PLACEMENT_MAX_W, availW)),
    height: clamp(want.height, PLACEMENT_MIN_H, Math.min(PLACEMENT_MAX_H, availH)),
  }
  if (want === f.size) {
    const shape = (own.width / own.height) / (size.width / size.height)
    if (shape < 1 / FILL_AR_FACTOR || shape > FILL_AR_FACTOR) return null
  }
  const along = (at: number, length: number, lines: number[], from: number, room: number) =>
    clamp(snapAxis(at - length / 2, length, lines, SNAP_TOL, CANVAS_GRID_SIZE), from, from + room - length)
  return {
    point: { x: along(rankAt.x, own.width, guides.xs, f.origin.x, availW), y: along(rankAt.y, own.height, guides.ys, f.origin.y, availH) },
    size: own,
  }
}

/** Spots a region has room for once it grows, keeping clear of all that is
 *  around it: on the right or below, else on the left or above. They continue
 *  the row or column of `beside`, else of all it holds. The regions around it
 *  grow with it. */
function growthSpots(space: CanvasSpace, region: Rect, size: Size, beside: Rect | null, gap: number): PlacementCandidate[] {
  const things = [...nodeRects(space.nodes), ...space.solids]
  const held = things.filter((r) => rectHolds(region, rectCenter(r)))
  const contents = boundingRect(held)
  const level = beside && rectHolds(region, rectCenter(beside)) ? beside : contents
  const around = space.regions.filter((r) => r !== region && rectContains(r, region))
    .sort((a, b) => a.size.width * a.size.height - b.size.width * b.size.height)

  const grown = (point: Point): PlacementCandidate[] => {
    const spot = { origin: point, size }
    if (things.some((r) => rectsOverlap(inflateRect(spot, gap - 1), r))) return []
    const steps: { region: Rect; to: Rect }[] = []
    let inner = spot
    for (const r of [region, ...around]) {
      const to = boundingRect([r, inflateRect(inner, PLACEMENT_GAP)])!
      if (rectContains(r, inflateRect(inner, r === region ? PLACEMENT_GAP : 0))) break
      const reaches = (other: Rect) => rectsOverlap(to, other) && !rectsOverlap(r, other)
      const crosses = (other: Rect) => other !== region && !around.includes(other) && reaches(other)
      if (things.some(reaches) || space.regions.some(crosses)) return []
      steps.push({ region: r, to })
      inner = to
    }
    const [first, ...rest] = steps
    return first ? [{ point, size, grows: { ...first, ...(rest.length ? { around: rest } : {}) } }] : []
  }
  if (!contents || !level) return grown({ x: region.origin.x + PLACEMENT_GAP, y: region.origin.y + PLACEMENT_GAP })
  const { origin, size: full } = contents
  const onward = [{ x: origin.x + full.width + gap, y: level.origin.y }, { x: level.origin.x, y: origin.y + full.height + gap }].flatMap(grown)
  return onward.length > 0 ? onward
    : [{ x: origin.x - size.width - gap, y: level.origin.y }, { x: level.origin.x, y: origin.y - size.height - gap }].flatMap(grown)
}

/** The part of the canvas in view; null while the view has no size. */
function inView({ offset, zoom, containerSize }: Viewport): Rect | null {
  if (containerSize.width <= 0 || containerSize.height <= 0) return null
  const from = viewToCanvas({ x: 0, y: 0 }, zoom, offset)
  const to = viewToCanvas({ x: containerSize.width, y: containerSize.height }, zoom, offset)
  return { origin: from, size: { width: to.x - from.x, height: to.y - from.y } }
}

/** With nothing around, where it goes hardly matters, so a panel gets a choice
 *  of sizes around `at`: its own, a larger and a smaller one. */
function sizesAt(at: Point, size: Size, fixedSize: boolean): PlacementCandidate[] {
  const point = snapToGrid(originCentredOn(at, size))
  if (fixedSize) return [{ point, size }]
  const scaled = (by: number): Size => ({
    width: Math.max(PLACEMENT_MIN_W, Math.min(PLACEMENT_MAX_W, snapScalar(size.width * by, CANVAS_GRID_SIZE))),
    height: Math.max(PLACEMENT_MIN_H, Math.min(PLACEMENT_MAX_H, snapScalar(size.height * by, CANVAS_GRID_SIZE))),
  })
  return [
    { point, size },
    { point: snapToGrid({ x: point.x + size.width + PLACEMENT_GAP, y: point.y }), size: scaled(1.4) },
    { point: snapToGrid({ x: point.x, y: point.y + size.height + PLACEMENT_GAP }), size: scaled(0.65) },
  ]
}

/**
 * The spots a new thing could go to, best first and clear of each other: the
 * numbered ghosts of the picker.
 *
 * Free space is split into its largest empty rects. In each, the spots right
 * beside what is there come first (they continue its rows and columns, at its
 * size and spacing, off the grid if it is), then one spot in a gap nothing lines
 * up with. The best is taken, counts as there from then on, and so on, so the
 * choices tile outward.
 *
 *  - `from` → around that, ranked by the model, in view or not.
 *  - `within` → only there. A full one grows (`grow`), and only one that has no
 *    way to grow lets a spot out.
 *  - A focused node on screen → around it. Else → across the view, nearest to
 *    `anchor` (the pointer) or its middle, in the region that is in first.
 *  - Nothing in view → a few sizes where the person looks.
 *  - `fixedSize` → every spot is `size`.
 */
export function recommendPlacements(
  space: CanvasSpace,
  focusedNodeId: string | null,
  size: Size,
  viewport: Viewport,
  anchor: Point | null,
  max = MAX_SPOTS,
  fixedSize = false,
  { from, within, grow }: PlacementHints = {},
): PlacementCandidate[] {
  const nodes = nodeRects(space.nodes)
  const things = [...nodes, ...space.solids]
  const lines = space.lines ?? []
  const view = inView(viewport)
  const onScreen = (r: Rect): boolean => !!view && rectsOverlap(r, view)
  const looksAt = anchor ?? (view ? rectCenter(view) : { x: 100 + size.width / 2, y: 100 + size.height / 2 })
  const focused = from?.rect ?? (focusedNodeId ? space.nodes[focusedNodeId]?.rect : undefined) ?? null
  const around = focused && (from || onScreen(focused)) ? focused : null
  const rankAt = around && (!within || rectContains(within, around)) ? rectCenter(around) : within ? rectCenter(within) : looksAt
  const blank = !from && !within && (view ? !blockers(space, PLACEMENT_GAP).some(onScreen) : nodes.length === 0)
  const gap = blank ? PLACEMENT_GAP : localPlacementGap(Object.values(space.nodes).filter((n) => onScreen(n.rect)), around ? rectCenter(around) : looksAt)
  const taken = blockers(space, gap)

  /** The region the person works in: the one asked for, else the smallest
   *  around `rankAt`. */
  const home = within ?? space.regions.filter((r) => rectHolds(r, rankAt))
    .sort((a, b) => a.size.width * a.size.height - b.size.width * b.size.height).at(0)

  /** Lower is better. */
  const cost = (spot: PlacementCandidate): number => {
    const r = spotRect(spot)
    const at = rectCenter(r)
    return (from ? -rateSpot(r, { from, things, lines })
      : within && !around ? Math.hypot(r.origin.x - within.origin.x, r.origin.y - within.origin.y)
      : Math.hypot(at.x - rankAt.x, at.y - rankAt.y) + (lines.some((p) => rectHolds(r, p)) ? LINE_COST : 0))
      + (home && !rectContains(home, r) ? OUT_OF_REGION : 0)
      // Where it belongs counts before what happens to be in view.
      + (from || within || onScreen(r) ? 0 : OUT_OF_VIEW)
  }

  /** The best of `spots` that keep a gap to everything there and to each
   *  other. */
  const best = (spots: readonly PlacementCandidate[]): PlacementCandidate[] => {
    const out: PlacementCandidate[] = []
    for (const { spot } of spots.map((spot) => ({ spot, cost: cost(spot) })).sort((a, b) => a.cost - b.cost)) {
      const room = inflateRect(spotRect(spot), gap - 1)
      if (out.length < max && ![...taken, ...out.map(spotRect)].some((r) => rectsOverlap(room, r))) out.push(spot)
    }
    return out
  }

  /** There is always a spot: the nearest free one. */
  const nearest = (): PlacementCandidate[] => {
    const looking = view && !around && !within && !nodes.some(onScreen)
    const point = looking
      ? findFreePosition({ ...space, nodes: {}, solids: things }, null, size, originCentredOn(rankAt, size))
      : findFreePosition(space, focusedNodeId, size, undefined, from?.rect ?? within)
    return [{ point: snapToGrid(point), size }]
  }

  const offered = blank ? best(sizesAt(rankAt, size, fixedSize)) : best(tile())
  const inHome = home && offered.filter((spot) => rectContains(home, spotRect(spot)))
  if (home && inHome!.length === 0 && grow) {
    const like = !fixedSize && focused && isPanelSize(focused.size) ? focused.size : size
    const grown = growthSpots(space, home, like, focused, gap)
    if (within && grown.length > 0) return grown.slice(0, max)
    const beyond = offered.filter((spot) => !grown.some((g) => rectsOverlap(inflateRect(spotRect(spot), gap - 1), spotRect(g))))
    offered.splice(0, offered.length, ...[...grown, ...beyond].slice(0, max))
  }
  return offered.length > 0 ? offered : nearest()

  function tile(): PlacementCandidate[] {
    const reach = (r: Rect, times: number): Rect => ({
      origin: { x: r.origin.x - (size.width + gap) * times, y: r.origin.y - (size.height + gap) * times },
      size: { width: r.size.width + (size.width + gap) * times * 2, height: r.size.height + (size.height + gap) * times * 2 },
    })
    // A panel shrinks into the view; what keeps its size may need room past it.
    const searched = within ?? (around ? reach(boundingRect([around, ...from?.kin ?? []])!, 2) : reach(view ?? { origin: looksAt, size: { width: 0, height: 0 } }, view && !fixedSize ? 0 : 1))
    const min: Size = fixedSize ? size : { width: PLACEMENT_MIN_W, height: PLACEMENT_MIN_H }
    const neighbors: Neighbor[] = nodes.map((rect) => ({ rect, mirrored: true }))
    // Something new also lines up with the note or skill it belongs to.
    for (const rect of from ? [from.rect, ...from.kin ?? []] : []) if (!nodes.includes(rect)) neighbors.push({ rect, mirrored: false })
    const corner = within && !around ? { point: { x: within.origin.x + gap, y: within.origin.y + Math.max(gap, REGION_HEADER) }, size } : null
    const guides = deriveGuides(space.nodes, gap)
    let free = freeRectangles(searched, taken.map((r) => inflateRect(r, gap)), min)
    const out: PlacementCandidate[] = []
    while (out.length < max && free.length > 0) {
      let choice: { spot: PlacementCandidate; cost: number } | null = null
      const sides = from ? out.map((spot) => sideKey(from.rect, spotRect(spot))) : []
      for (const f of free) {
        const beside = spotsBeside(f, neighbors, size, fixedSize, gap)
        if (corner && rectContains(f, spotRect(corner))) beside.push(corner)
        const inGap = beside.length === 0 ? spotInGap(f, { neighbors, size, fixedSize, gap, rankAt, guides }) : null
        for (const spot of inGap ? [inGap] : beside) {
          const c = cost(spot) + (from ? SAME_SIDE * sides.filter((side) => side === sideKey(from.rect, spotRect(spot))).length : 0)
          if (!choice || c < choice.cost) choice = { spot, cost: c }
        }
      }
      if (!choice) break
      out.push(choice.spot)
      const rect = spotRect(choice.spot)
      neighbors.push({ rect, mirrored: true })
      free = pruneFreeRects(free.flatMap((f) => splitFree(f, inflateRect(rect, gap))), min)
    }
    return out
  }
}

/**
 * Snap a desired top-left to the nearest grid-aligned, overlap-free position by
 * spiralling outward. Used by the free "click-anywhere" placement escape hatch
 * so a manual drop lands cleanly instead of on top of what is there. The person
 * chose the region, so its edge does not push the spot out of it.
 */
export function nudgeToFree(
  space: CanvasSpace,
  size: Size,
  desired: Point,
): Point {
  const grid = CANVAS_GRID_SIZE
  const snap = (v: number) => snapScalar(v, grid)
  const start = { x: snap(desired.x), y: snap(desired.y) }
  const taken = [...nodeRects(space.nodes), ...space.solids]
  const free = (p: Point) =>
    !taken.some((other) => rectsOverlap(other, { origin: p, size }))
  if (free(start)) return start
  for (let r = 1; r <= 25; r++) {
    for (let dy = -r; dy <= r; dy++) {
      for (let dx = -r; dx <= r; dx++) {
        if (Math.max(Math.abs(dx), Math.abs(dy)) !== r) continue // ring only
        const p = { x: start.x + dx * grid * 2, y: start.y + dy * grid * 2 }
        if (free(p)) return p
      }
    }
  }
  return start // give up — allow the overlap rather than refuse the placement
}
