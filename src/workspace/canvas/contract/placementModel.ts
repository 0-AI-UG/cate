// The learned part of placement: how good a spot is for something that belongs
// to what is at `from`. What is allowed (clear of everything, in the right
// area) is decided before, by rules; this only ranks. The weights come from
// the example canvases in `scripts/placement-model`: to change what Cate finds
// good, change an example and train again. Pure.

import { boundingRect, inflateRect, rectCenter, rectHolds, rectsOverlap, type Point, type Rect } from './geometry'
import { SPOT_WEIGHTS } from './placementWeights'

export type PlacementSide = 'left' | 'right' | 'above' | 'below'

/** What a new thing belongs to. */
export interface PlacementSource {
  rect: Rect
  /** The side of it the new thing goes on. */
  side: PlacementSide
  /** What already belongs to it in the same way (the other panels connected to
   *  it): the new one joins their line. */
  kin?: readonly Rect[]
}

export interface SpotScene {
  from: PlacementSource
  /** Everything else there is, which may stand between a spot and `from`. */
  things: readonly Rect[]
  lines: readonly Point[]
}

/** The features of a spot, in the order of the weights. */
export const SPOT_FEATURES = [
  'ahead', 'after', 'before', 'behind', 'diagonal',
  'away', 'offLevel',
  'nextInLine', 'previousInLine', 'pastKin', 'awayFromKin', 'aheadWithKin', 'awayWithKin',
  'coversLine', 'hidden', 'spread',
] as const

const right = (r: Rect) => r.origin.x + r.size.width
const bottom = (r: Rect) => r.origin.y + r.size.height

/** `r` turned so that `side` points right: every feature is then the same for
 *  a canvas that runs left, up or down. */
export function turned({ origin: { x, y }, size: { width, height } }: Rect, side: PlacementSide): Rect {
  switch (side) {
    case 'right': return { origin: { x, y }, size: { width, height } }
    case 'left': return { origin: { x: -x - width, y }, size: { width, height } }
    case 'below': return { origin: { x: y, y: x }, size: { width: height, height: width } }
    case 'above': return { origin: { x: -y - height, y: x }, size: { width: height, height: width } }
  }
}

/** The space between two rects, along x and along y; negative where they
 *  share a run. */
function gaps(a: Rect, b: Rect): { x: number; y: number; away: number } {
  const x = Math.max(b.origin.x - right(a), a.origin.x - right(b))
  const y = Math.max(b.origin.y - bottom(a), a.origin.y - bottom(b))
  return { x, y, away: Math.hypot(Math.max(0, x), Math.max(0, y)) }
}

/** Whether the straight way between the middles of `a` and `b` runs through `r`. */
function between(a: Rect, b: Rect, r: Rect): boolean {
  const p = rectCenter(a)
  const q = rectCenter(b)
  let from = 0
  let to = 1
  for (const [start, delta, low, high] of [
    [p.x, q.x - p.x, r.origin.x, right(r)],
    [p.y, q.y - p.y, r.origin.y, bottom(r)],
  ]) {
    if (delta === 0) {
      if (start <= low || start >= high) return false
      continue
    }
    const t = [(low - start) / delta, (high - start) / delta]
    from = Math.max(from, Math.min(...t))
    to = Math.min(to, Math.max(...t))
  }
  return from < to
}

const area = (r: Rect) => r.size.width * r.size.height
/** Distances count per this many canvas units, and no further than `FAR`. */
const UNIT = 1000
const FAR = 4
/** How far off a line still counts as on it. */
const LEVEL = 30

export function spotFeatures(at: Rect, { from, things, lines }: SpotScene): number[] {
  const spot = turned(at, from.side)
  const source = turned(from.rect, from.side)
  const kin = (from.kin ?? []).map((r) => turned(r, from.side))
  const gap = gaps(source, spot)
  const beside = gap.x >= 0 && gap.y < 0
  const stacked = gap.y >= 0 && gap.x < 0
  const ahead = beside && spot.origin.x >= source.origin.x
  const after = stacked && spot.origin.y >= source.origin.y
  const inLine = kin.filter((k) => Math.abs(k.origin.x - spot.origin.x) <= LEVEL || Math.abs(right(k) - right(spot)) <= LEVEL)
  const near = (k: Rect) => gaps(k, spot).away <= 100
  const next = inLine.some((k) => near(k) && spot.origin.y >= bottom(k))
  const previous = !next && inLine.some((k) => near(k) && bottom(spot) <= k.origin.y)
  const far = (d: number) => Math.min(FAR, Math.max(0, d) / UNIT)
  const group = [source, ...kin]
  const box = boundingRect(group)!
  return [
    ahead, after, stacked && !after, beside && !ahead, !beside && !stacked,
    far(gap.away), far(beside ? Math.abs(spot.origin.y - source.origin.y) : Math.abs(spot.origin.x - source.origin.x)),
    next, previous,
    kin.some((k) => gaps(k, spot).y < 0 && spot.origin.x >= right(k)),
    kin.length ? far(Math.min(...kin.map((k) => gaps(k, spot).away))) : 0,
    kin.length > 0 && ahead,
    kin.length ? far(gap.away) : 0,
    lines.some((p) => rectHolds(at, p)),
    things.some((r) => r !== from.rect && !rectsOverlap(r, from.rect) && !from.kin?.includes(r) && between(from.rect, at, inflateRect(r, -1))),
    Math.min(FAR, area(boundingRect([box, spot])!) / area(box) / 10),
  ].map(Number)
}

/** How good a spot is; higher is better. */
export function rateSpot(spot: Rect, scene: SpotScene, weights: readonly number[] = SPOT_WEIGHTS): number {
  return spotFeatures(spot, scene).reduce((sum, value, i) => sum + value * weights[i], 0)
}
