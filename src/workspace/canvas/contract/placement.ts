// Free-slot placement: where a new canvas node goes. Powers the interactive
// ghost picker (recommendPlacements) and auto-placement (findFreePosition,
// nudgeToFree). What the canvas holds in, candidate spots out. The newest node
// is the last one in the record (records keep insertion order).

import type { Box, Point, Rect, Size } from './geometry'
import {
  CANVAS_GRID_SIZE,
  inflateRect,
  originCentredOn,
  rectContains,
  rectHolds,
  rectsOverlap,
  snapScalar,
  snapToGrid,
  viewToCanvas,
} from './geometry'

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
}

/** A region's edges, as lines nothing may lie across. */
function edges({ origin: { x, y }, size: { width, height } }: Rect): Rect[] {
  const line = (x: number, y: number, width: number, height: number): Rect => ({ origin: { x, y }, size: { width, height } })
  return [line(x, y, width, 0), line(x, y + height, width, 0), line(x, y, 0, height), line(x + width, y, 0, height)]
}

const nodeRects = (nodes: Nodes): Rect[] => Object.values(nodes).map((node) => node.rect)

/** What a spot Cate picks stays clear of. */
const blockers = (space: CanvasSpace): Rect[] => [...nodeRects(space.nodes), ...space.solids, ...space.regions.flatMap(edges)]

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
}

/** Where a new node goes: straight to a spot, or a choice among spots. */
export type PlacementPlan =
  | { kind: 'place'; point: Point; size: Size }
  | { kind: 'pick'; candidates: PlacementCandidate[] }

export interface PlacementPlanOptions {
  /** The node the person works in; spots pack around it. */
  focusedNodeId?: string | null
  /** Canvas point (the pointer) that ranks the spots. */
  anchor?: Point | null
  /** The person picks among spots when there is a choice (default true); else
   *  the best one is taken. */
  pick?: boolean
}

/**
 * How every client places a new node of `size`. A canvas without nodes has
 * nothing to choose between: the node goes centred where the person is
 * looking, or to the nearest free spot.
 * Otherwise the person picks among the recommended spots or, with picking
 * off, it goes to the best of them. Each point is final: apply it as is.
 */
export function planPlacement(space: CanvasSpace, size: Size, viewport: Viewport, options: PlacementPlanOptions = {}): PlacementPlan {
  const focused = options.focusedNodeId ?? null
  if (Object.keys(space.nodes).length === 0) {
    const { offset, zoom, containerSize } = viewport
    const centred = containerSize.width > 0 && containerSize.height > 0
      ? originCentredOn(viewToCanvas({ x: containerSize.width / 2, y: containerSize.height / 2 }, zoom, offset), size)
      : undefined
    return { kind: 'place', point: findFreePosition(space, focused, size, centred), size }
  }
  const candidates = recommendPlacements(space, focused, size, viewport, options.anchor ?? null)
  return options.pick === false ? { kind: 'place', ...candidates[0] } : { kind: 'pick', candidates }
}

/** The rect of a new node nobody picks a spot for, whoever opens it: at
 *  `position` (the nearest free spot to it unless `exact`), else the spot the
 *  picker would offer first with the node `besideId` (else the newest) in the
 *  middle of the view. */
export function newNodeRect(
  space: CanvasSpace,
  size: Size,
  { besideId = null, position, exact }: { besideId?: string | null; position?: Point; exact?: boolean } = {},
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
  const best = recommendPlacements(space, id, size, viewport, null)[0]
  return { origin: best.point, size: best.size }
}

/**
 * Find a free position for something new that overlaps nothing on the canvas:
 * `preferred` when it is free. Else, from the reference (the focused node, else
 * the most recently created one, else the preferred spot) search outward
 * in all four cardinal directions, jumping past obstacles along each ray, and
 * return the slot whose center is closest to the reference's center.
 */
export function findFreePosition(
  space: CanvasSpace,
  focusedNodeId: string | null,
  defaultSize: Size,
  preferred?: Point,
): Point {
  const { nodes } = space
  const taken = blockers(space)
  const gap = PLACEMENT_GAP
  const grid = CANVAS_GRID_SIZE
  const snap = (v: number) => snapScalar(v, grid)
  const overlaps = (p: Point) => {
    const rect = { origin: p, size: defaultSize }
    return taken.find((other) => rectsOverlap(other, rect))
  }

  const node = (focusedNodeId && nodes[focusedNodeId]) || Object.values(nodes).at(-1)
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
 *  larger than MAX (a huge neighbor doesn't yield an enormous panel). */
const PLACEMENT_MIN_W = 280
const PLACEMENT_MIN_H = 180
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

/** Drop too-small (< PLACEMENT_MIN) and subsumed rects from a free-rect list, and
 *  cap the count for speed. */
function pruneFreeRects(rects: Rect[]): Rect[] {
  const out: Rect[] = []
  for (const r of rects) {
    if (r.size.width < PLACEMENT_MIN_W || r.size.height < PLACEMENT_MIN_H) continue
    if (out.some((o) => rectContains(o, r))) continue
    for (let i = out.length - 1; i >= 0; i--) if (rectContains(r, out[i])) out.splice(i, 1)
    out.push(r)
    if (out.length >= 80) break
  }
  return out
}

/** Decompose `area` minus `obstacles` into its maximal empty rectangles (each at
 *  least PLACEMENT_MIN in size). Obstacles should already be inflated by the gap so
 *  every emitted rect keeps its clearance. */
function freeRectangles(area: Rect, obstacles: Rect[]): Rect[] {
  let free: Rect[] = [area]
  for (const obs of obstacles) free = pruneFreeRects(free.flatMap((f) => splitFree(f, obs)))
  return free
}

/**
 * Recommend where a new node should go, for the interactive "ghost" picker.
 *
 * Decompose free space into rectangles and pack non-overlapping choices near
 * the focus or cursor. First try exact cardinal copies of every neighbor that
 * fits, including previously placed ghosts, to continue aligned rows and columns.
 * Preserve off-grid edges and reuse compact spacing from nearby aligned panels.
 * Where exact copies cannot fit, project a mirrored size into the free rectangle
 * or fill a useful bounded gap, with minimum size and aspect-ratio guards.
 *
 *  - A focused node on screen → packs around it (ranked from its centre).
 *  - Nothing focused → packs across the viewport, ranked from the cursor.
 *  - Nothing on screen → a few spots centred where you're looking.
 *  - In a region (an area) → the spots in it come first.
 *
 * @param anchor canvas-space point (mouse pos) used to rank spots and centre the
 *               empty-canvas case; falls back to the viewport / focused centre.
 */
export function recommendPlacements(
  space: CanvasSpace,
  focusedNodeId: string | null,
  size: Size,
  viewport: Viewport,
  anchor: Point | null,
  max = 6,
): PlacementCandidate[] {
  const grid = CANVAS_GRID_SIZE
  const snapPt = (p: Point): Point => snapToGrid(p, grid)
  let gap = PLACEMENT_GAP
  const std = size

  const { offset, zoom, containerSize } = viewport
  const hasVp = containerSize.width > 0 && containerSize.height > 0
  const vTL = viewToCanvas({ x: 0, y: 0 }, zoom, offset)
  const vBR = viewToCanvas({ x: containerSize.width, y: containerSize.height }, zoom, offset)
  const viewRect: Rect = { origin: vTL, size: { width: vBR.x - vTL.x, height: vBR.y - vTL.y } }
  const viewCenter: Point = { x: vTL.x + viewRect.size.width / 2, y: vTL.y + viewRect.size.height / 2 }
  const onScreen = (r: Rect): boolean => hasVp && rectsOverlap(r, viewRect)

  const { nodes } = space
  const nodeList = Object.values(nodes)
  const taken = blockers(space)

  type Raw = { point: Point; size: Size }

  /** Lower is better: how far a spot is from `rankAt`, one in the smallest
   *  region around `rankAt` before any outside it. */
  const scoreFrom = (rankAt: Point) => {
    const home = space.regions.filter((r) => rectHolds(r, rankAt)).sort((a, b) => a.size.width * a.size.height - b.size.width * b.size.height)[0]
    return ({ point, size }: Raw): number =>
      Math.hypot(point.x + size.width / 2 - rankAt.x, point.y + size.height / 2 - rankAt.y)
      + (home && !rectContains(home, { origin: point, size }) ? 1e6 : 0)
  }

  // Rank by proximity to `rankAt` (on-screen first), dedupe, and accept only spots
  // that keep a gap to everything there and to each other. Always returns ≥1.
  const finalize = (raw: Raw[], rankAt: Point): PlacementCandidate[] => {
    const clear = (rect: Rect, others: Rect[]) => !others.some((r) => rectsOverlap(inflateRect(rect, gap - 1), r))
    const seen = new Set<string>()
    const score = scoreFrom(rankAt)
    const ranked = raw
      // Trust incoming points: the packer already positioned each spot on a guide
      // or the grid and clamped it inside its gap-carrying free rect. Re-snapping
      // here would nudge a guide-aligned spot (common when a window's size/edge is
      // off-grid) by up to half a grid step, cutting its clearance below the gap so
      // the very next check drops it. Blank-canvas spots are snapped in centred().
      .map((c) => ({ point: c.point, size: c.size }))
      .filter((c) => {
        const k = `${c.point.x},${c.point.y},${c.size.width},${c.size.height}`
        return seen.has(k) ? false : (seen.add(k), true)
      })
      .map((c) => {
        const rect: Rect = { origin: c.point, size: c.size }
        const vis = onScreen(rect)
        return { rect, point: c.point, size: c.size, vis, score: (vis ? 0 : 1e9) + score(c) }
      })
      .sort((a, b) => a.score - b.score)

    const out: PlacementCandidate[] = []
    const offered: Rect[] = []
    for (const c of ranked) {
      if (out.length >= max) break
      if (!clear(c.rect, taken) || !clear(c.rect, offered)) continue
      offered.push(c.rect)
      out.push({ point: c.point, size: c.size })
    }
    if (out.length === 0) {
      // With no node in view, the nearest spot to where the person looks.
      const near = hasVp && !nodeList.some((n) => onScreen(n.rect))
        ? findFreePosition({ ...space, nodes: {}, solids: [...space.solids, ...nodeRects(nodes)] }, null, std, originCentredOn(rankAt, std))
        : findFreePosition(space, focusedNodeId, std)
      const p = snapPt(near)
      out.push({ point: p, size: std })
    }
    return out
  }

  // A few spots centred on a point (empty canvas / blank viewport).
  const centred = (c: Point): Raw[] => {
    // On an empty/blank area, position is irrelevant — so offer the meaningful
    // choice instead: SIZE. Default (centred, ranks best), a larger option, and a
    // compact one. Grid-snapped at the source (finalize trusts incoming points as-is;
    // it no longer re-snaps, which would nudge guide-aligned packed spots off their
    // cleared positions), so the blank-canvas spots must arrive grid-aligned.
    const sized = (w: number, h: number): Size => ({
      width: Math.max(PLACEMENT_MIN_W, Math.min(PLACEMENT_MAX_W, snapScalar(w, grid))),
      height: Math.max(PLACEMENT_MIN_H, Math.min(PLACEMENT_MAX_H, snapScalar(h, grid))),
    })
    const def = std
    const large = sized(std.width * 1.4, std.height * 1.4)
    const compact = sized(std.width * 0.65, std.height * 0.65)
    const tl = snapPt({ x: c.x - def.width / 2, y: c.y - def.height / 2 })
    return [
      { point: tl, size: def },
      { point: snapPt({ x: tl.x + def.width + gap, y: tl.y }), size: large },
      { point: snapPt({ x: tl.x, y: tl.y + def.height + gap }), size: compact },
    ]
  }

  const onScreenNodes = nodeList.filter((n) => onScreen(n.rect))
  if (nodeList.length === 0 && !hasVp) {
    const c = anchor ?? { x: 100 + std.width / 2, y: 100 + std.height / 2 }
    return finalize(centred(c), c)
  }
  if (!taken.some(onScreen)) {
    const c = anchor ?? viewCenter // panned to empty space → place where looking
    return finalize(centred(c), c)
  }

  // PLACE AREA + ranking point. A focused node on screen → a generous area around
  // it, ranked from its centre so recs hug it. Otherwise → the whole viewport,
  // ranked from the cursor (a wider spread, biased to where you're looking).
  const focused = (focusedNodeId && nodes[focusedNodeId]?.rect) || null
  const focusedOnScreen = !!focused && onScreen(focused)
  const spacingAt = focusedOnScreen && focused
    ? { x: focused.origin.x + focused.size.width / 2, y: focused.origin.y + focused.size.height / 2 }
    : anchor ?? viewCenter
  gap = localPlacementGap(onScreenNodes, spacingAt)
  const pitchX = std.width + gap
  const pitchY = std.height + gap

  let area: Rect
  let rankAt: Point
  if (focusedOnScreen && focused) {
    const mx = pitchX * 2
    const my = pitchY * 2
    area = {
      origin: { x: focused.origin.x - mx, y: focused.origin.y - my },
      size: { width: focused.size.width + mx * 2, height: focused.size.height + my * 2 },
    }
    rankAt = { x: focused.origin.x + focused.size.width / 2, y: focused.origin.y + focused.size.height / 2 }
  } else {
    rankAt = anchor ?? viewCenter
    area = viewRect
  }

  // Keep both free rectangles and placed ghosts so each choice can continue
  // the existing layout without colliding with another recommendation.
  const clamp = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, v))
  let free = freeRectangles(area, taken.map((r) => inflateRect(r, gap)))
  // Spots also mirror already-placed ghosts (not just real windows), so the
  // recommendations tile outward into a uniform grid. Grows as ghosts are placed.
  const obstacles: Rect[] = nodeRects(nodes).map((r) => inflateRect(r, gap))

  const guides = deriveGuides(nodes, gap)
  const scoreOf = scoreFrom(rankAt)

  const raw: Raw[] = []
  for (let n = 0; n < max && free.length > 0; n++) {
    let best:
      | { point: Point; size: Size; score: number }
      | null = null
    for (const f of free) {
      // Free boundaries already include clearance. Rounding them inward loses
      // exact neighbor sizes and turns fractional gutters into uneven spacing.
      const ix0 = f.origin.x
      const ix1 = f.origin.x + f.size.width
      const iy0 = f.origin.y
      const iy1 = f.origin.y + f.size.height
      const availW = ix1 - ix0, availH = iy1 - iy0
      if (availW < PLACEMENT_MIN_W || availH < PLACEMENT_MIN_H) continue

      // Try every neighbor at its exact cardinal positions before projecting
      // the cursor into free space. A large neighbor must not hide a smaller
      // matching tile, and cursor movement must not stagger an aligned row.
      let aligned: (Raw & { score: number }) | null = null
      for (const obstacle of obstacles) {
        const size = {
          width: obstacle.size.width - gap * 2,
          height: obstacle.size.height - gap * 2,
        }
        if (size.width < PLACEMENT_MIN_W || size.width > PLACEMENT_MAX_W ||
            size.height < PLACEMENT_MIN_H || size.height > PLACEMENT_MAX_H) continue
        const x = obstacle.origin.x + gap
        const y = obstacle.origin.y + gap
        const points = [
          { x: x + size.width + gap, y },
          { x: x - size.width - gap, y },
          { x, y: y + size.height + gap },
          { x, y: y - size.height - gap },
        ]
        for (const point of points) {
          if (!rectContains(f, { origin: point, size })) continue
          const score = scoreOf({ point, size })
          if (!aligned || score < aligned.score) aligned = { point, size, score }
        }
      }
      if (aligned) {
        if (!best || aligned.score < best.score) best = aligned
        continue
      }

      // Balanced sizing: mirror a neighbor when it fits (uniform tiles), else
      // grow-to-fill a genuinely empty gap that is at least USEFUL_MIN in both
      // dimensions (so real gaps get used, thin slivers are skipped), else the
      // per-type default where no neighbor exists.
      const neighbor = matchedNeighborSize(f, obstacles, gap, rankAt)
      const mirrorFits =
        !!neighbor && availW >= neighbor.width - FIT_TOL && availH >= neighbor.height - FIT_TOL
      let targetW: number
      let targetH: number
      let filled = false
      if (mirrorFits) {
        // Clean uniform mirror tile (equals a real neighbor) — always offered.
        targetW = neighbor!.width
        targetH = neighbor!.height
      } else if (neighbor) {
        // Mirror does not fit: grow to fill the gap, but only if it's useful —
        // drop thin slivers.
        if (availW < USEFUL_MIN_W || availH < USEFUL_MIN_H) continue
        targetW = availW
        targetH = availH
        filled = true
      } else {
        // No neighbor at all → default size; skip if it doesn't fit.
        if (availW < std.width - FIT_TOL || availH < std.height - FIT_TOL) continue
        targetW = std.width
        targetH = std.height
      }
      const w = clamp(targetW, PLACEMENT_MIN_W, Math.min(PLACEMENT_MAX_W, availW))
      const h = clamp(targetH, PLACEMENT_MIN_H, Math.min(PLACEMENT_MAX_H, availH))

      // Aspect-ratio guard — grow-to-fill ONLY. A filled gap whose final clamped
      // shape strays too far from the panel's natural AR (a tall/narrow or
      // wide/flat tile) is skipped. Mirror and default tiles are exempt.
      if (filled) {
        const ar = w / h
        const defAR = std.width / std.height
        if (ar < defAR / FILL_AR_FACTOR || ar > defAR * FILL_AR_FACTOR) continue
      }

      const rawX = rankAt.x - w / 2
      const rawY = rankAt.y - h / 2
      const point = {
        x: clamp(snapAxis(rawX, w, guides.xs, SNAP_TOL, grid), ix0, ix1 - w),
        y: clamp(snapAxis(rawY, h, guides.ys, SNAP_TOL, grid), iy0, iy1 - h),
      }
      const score = scoreOf({ point, size: { width: w, height: h } })
      if (!best || score < best.score) {
        best = {
          point,
          size: { width: w, height: h },
          score,
        }
      }
    }
    if (!best) break
    raw.push({ point: best.point, size: best.size })
    const placed = inflateRect({ origin: best.point, size: best.size }, gap)
    obstacles.push(placed)
    free = pruneFreeRects(free.flatMap((f) => splitFree(f, placed)))
  }

  return finalize(raw, rankAt)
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
