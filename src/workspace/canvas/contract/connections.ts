// Curves between two rects on a canvas (a relation between two panels):
// anchors on their sides, the path and its midpoint, and where a panel
// dropped at a connection's end goes.

import type { Point, Rect } from './geometry'
import { PLACEMENT_GAP } from './placement'

/** A side of a rect a connection leaves or enters by. */
export type PanelConnectionSide = 'top' | 'right' | 'bottom' | 'left'

/** Lines, arrowheads, handle dots and a dropped panel's port all sit on the
 *  panel's edge itself: nothing floats in the gap. */
const PORT_ENDPOINT_GAP = 0
const EDGE_GAP = PORT_ENDPOINT_GAP

interface Anchor extends Point {
  normal: Point
}

function center(rect: Rect): Point {
  return {
    x: rect.origin.x + rect.size.width / 2,
    y: rect.origin.y + rect.size.height / 2,
  }
}

function anchors(rect: Rect): Anchor[] {
  const middle = center(rect)
  return [
    { x: rect.origin.x, y: middle.y, normal: { x: -1, y: 0 } },
    { x: middle.x, y: rect.origin.y, normal: { x: 0, y: -1 } },
    { x: rect.origin.x + rect.size.width, y: middle.y, normal: { x: 1, y: 0 } },
    { x: middle.x, y: rect.origin.y + rect.size.height, normal: { x: 0, y: 1 } },
  ]
}

const SIDE_INDEX: Record<PanelConnectionSide, number> = { left: 0, top: 1, right: 2, bottom: 3 }
const SIDE_NORMAL: Record<PanelConnectionSide, Point> = {
  left: { x: -1, y: 0 },
  top: { x: 0, y: -1 },
  right: { x: 1, y: 0 },
  bottom: { x: 0, y: 1 },
}

function panelOriginForPort(end: Point, size: Rect['size'], side: PanelConnectionSide): Point {
  switch (side) {
    case 'left': return { x: end.x + PORT_ENDPOINT_GAP, y: end.y - size.height / 2 }
    case 'right': return { x: end.x - size.width - PORT_ENDPOINT_GAP, y: end.y - size.height / 2 }
    case 'top': return { x: end.x - size.width / 2, y: end.y + PORT_ENDPOINT_GAP }
    case 'bottom': return { x: end.x - size.width / 2, y: end.y - size.height - PORT_ENDPOINT_GAP }
  }
}

function overlapArea(a: Rect, b: Rect, padding = 0): number {
  const left = Math.max(a.origin.x, b.origin.x - padding)
  const top = Math.max(a.origin.y, b.origin.y - padding)
  const right = Math.min(a.origin.x + a.size.width, b.origin.x + b.size.width + padding)
  const bottom = Math.min(a.origin.y + a.size.height, b.origin.y + b.size.height + padding)
  return Math.max(0, right - left) * Math.max(0, bottom - top)
}

/** Place a new panel so one of its ports lands exactly on `end`. The natural
 * facing side wins when space is equal; surrounding panels can make any of the
 * other three sides the less obstructed choice. */
export function panelPlacementAtConnectionEnd(
  end: Point,
  size: Rect['size'],
  obstacles: readonly Rect[],
  preferredSide: PanelConnectionSide,
  visibleBounds?: Rect,
): { origin: Point; side: PanelConnectionSide } {
  const sides = [preferredSide, ...(['top', 'right', 'bottom', 'left'] as PanelConnectionSide[])
    .filter((side) => side !== preferredSide)]
  let best = { origin: panelOriginForPort(end, size, sides[0]), side: sides[0], score: Number.POSITIVE_INFINITY }
  for (const side of sides) {
    const origin = panelOriginForPort(end, size, side)
    const candidate = { origin, size }
    const overlap = obstacles.reduce((sum, obstacle) => sum + overlapArea(candidate, obstacle), 0)
    const clearance = obstacles.reduce(
      (sum, obstacle) => sum + overlapArea(candidate, obstacle, PLACEMENT_GAP) - overlapArea(candidate, obstacle),
      0,
    )
    const outside = visibleBounds
      ? size.width * size.height - overlapArea(candidate, visibleBounds)
      : 0
    const score = overlap * 1_000_000 + outside * 1_000 + clearance
    if (score < best.score) best = { origin, side, score }
  }
  return { origin: best.origin, side: best.side }
}

export function panelConnectionAnchor(rect: Rect, side: PanelConnectionSide): Point {
  const boundary = anchors(rect)[SIDE_INDEX[side]]
  return {
    x: boundary.x + boundary.normal.x * PORT_ENDPOINT_GAP,
    y: boundary.y + boundary.normal.y * PORT_ENDPOINT_GAP,
  }
}

export function panelConnectionPathFromPoints(
  start: Point,
  end: Point,
  sourceSide: PanelConnectionSide,
  targetSide: PanelConnectionSide,
): string {
  const { c1, c2 } = panelConnectionControlPoints(start, end, sourceSide, targetSide)
  return `M ${start.x} ${start.y} C ${c1.x} ${c1.y}, ${c2.x} ${c2.y}, ${end.x} ${end.y}`
}

function panelConnectionControlPoints(
  start: Point,
  end: Point,
  sourceSide: PanelConnectionSide,
  targetSide: PanelConnectionSide,
): { c1: Point; c2: Point } {
  const routeDistance = Math.hypot(end.x - start.x, end.y - start.y)
  const bend = Math.min(80, routeDistance * 0.25)
  const sourceNormal = SIDE_NORMAL[sourceSide]
  const targetNormal = SIDE_NORMAL[targetSide]
  const c1 = { x: start.x + sourceNormal.x * bend, y: start.y + sourceNormal.y * bend }
  const c2 = { x: end.x + targetNormal.x * bend, y: end.y + targetNormal.y * bend }
  return { c1, c2 }
}

function quinticControlPoints(
  start: Point,
  end: Point,
  sourceSide: PanelConnectionSide,
  targetSide: PanelConnectionSide,
  waypoint?: Point,
): [Point, Point, Point, Point, Point, Point] {
  const { c1, c2 } = panelConnectionControlPoints(start, end, sourceSide, targetSide)
  // Degree-elevate the original cubic so an untouched link keeps exactly the
  // same shape while gaining two interior controls for waypoint routing.
  const controls: [Point, Point, Point, Point, Point, Point] = [
    start,
    { x: start.x * 0.4 + c1.x * 0.6, y: start.y * 0.4 + c1.y * 0.6 },
    { x: start.x * 0.1 + c1.x * 0.6 + c2.x * 0.3, y: start.y * 0.1 + c1.y * 0.6 + c2.y * 0.3 },
    { x: c1.x * 0.3 + c2.x * 0.6 + end.x * 0.1, y: c1.y * 0.3 + c2.y * 0.6 + end.y * 0.1 },
    { x: c2.x * 0.6 + end.x * 0.4, y: c2.y * 0.6 + end.y * 0.4 },
    end,
  ]
  if (waypoint) {
    const midpoint = bezierPoint(controls, 0.5)
    // At t=.5 the two middle controls contribute 20/32 together.
    const dx = (waypoint.x - midpoint.x) * 8 / 5
    const dy = (waypoint.y - midpoint.y) * 8 / 5
    controls[2] = { x: controls[2].x + dx, y: controls[2].y + dy }
    controls[3] = { x: controls[3].x + dx, y: controls[3].y + dy }
  }
  return controls
}

function bezierPoint(controls: readonly Point[], t: number): Point {
  const points = controls.map((point) => ({ ...point }))
  for (let level = points.length - 1; level > 0; level -= 1) {
    for (let index = 0; index < level; index += 1) {
      points[index] = {
        x: points[index].x * (1 - t) + points[index + 1].x * t,
        y: points[index].y * (1 - t) + points[index + 1].y * t,
      }
    }
  }
  return points[0]
}

function quinticDerivative(controls: readonly Point[], t: number): Point {
  return bezierPoint(controls.slice(0, -1).map((point, index) => ({
    x: 5 * (controls[index + 1].x - point.x),
    y: 5 * (controls[index + 1].y - point.y),
  })), t)
}

/** A connection's curve as data, the same on every client: from `start`
 *  through cubic segments (the quintic drawn as four), with its interior
 *  midpoint, where its relation's chip sits, and the arrowhead at its end
 *  (tip, then the two back corners) that shows its direction. */
export interface PanelConnectionCurve {
  start: Point
  segments: Array<{ c1: Point; c2: Point; end: Point }>
  midpoint: Point
  arrow: [Point, Point, Point]
}

function quinticSegments(controls: readonly Point[]): PanelConnectionCurve['segments'] {
  const count = 4
  const step = 1 / count
  const scale = step / 3
  return Array.from({ length: count }, (_, index) => {
    const t0 = index * step
    const t1 = (index + 1) * step
    const start = bezierPoint(controls, t0)
    const end = bezierPoint(controls, t1)
    const startDerivative = quinticDerivative(controls, t0)
    const endDerivative = quinticDerivative(controls, t1)
    return {
      c1: { x: start.x + startDerivative.x * scale, y: start.y + startDerivative.y * scale },
      c2: { x: end.x - endDerivative.x * scale, y: end.y - endDerivative.y * scale },
      end,
    }
  })
}

/** The curve as an SVG path. */
export function panelConnectionCurvePath(curve: PanelConnectionCurve): string {
  return curve.segments.reduce(
    (path, { c1, c2, end }) => `${path} C ${c1.x} ${c1.y}, ${c2.x} ${c2.y}, ${end.x} ${end.y}`,
    `M ${curve.start.x} ${curve.start.y}`,
  )
}

const CURVE_STEPS = 24

/** The point of the curve closest to `point`. */
/** Points along a curve, close enough together that nothing a panel's size
 *  lies on it without holding one. */
export function curvePoints(curve: PanelConnectionCurve): Point[] {
  let from = curve.start
  return [from, ...curve.segments.flatMap(({ c1, c2, end }) => {
    const controls = [from, c1, c2, end]
    from = end
    return Array.from({ length: CURVE_STEPS }, (_, step) => bezierPoint(controls, (step + 1) / CURVE_STEPS))
  })]
}

export function nearestOnCurve(curve: PanelConnectionCurve, point: Point): Point {
  let nearest = curve.start
  let shortest = Number.POSITIVE_INFINITY
  let from = curve.start
  for (const { c1, c2, end } of curve.segments) {
    const controls = [from, c1, c2, end]
    let a = from
    for (let step = 1; step <= CURVE_STEPS; step += 1) {
      const b = bezierPoint(controls, step / CURVE_STEPS)
      const along = { x: b.x - a.x, y: b.y - a.y }
      const length = along.x ** 2 + along.y ** 2
      const t = length ? Math.max(0, Math.min(1, ((point.x - a.x) * along.x + (point.y - a.y) * along.y) / length)) : 0
      const candidate = { x: a.x + along.x * t, y: a.y + along.y * t }
      const distance = Math.hypot(point.x - candidate.x, point.y - candidate.y)
      if (distance < shortest) [shortest, nearest] = [distance, candidate]
      a = b
    }
    from = end
  }
  return nearest
}

function resolvePanelConnection(
  source: Rect,
  target: Rect,
  sourceSide?: PanelConnectionSide,
  targetSide?: PanelConnectionSide,
): { start: Point; end: Point; sourceSide: PanelConnectionSide; targetSide: PanelConnectionSide } | null {
  const sourceCenter = center(source)
  const targetCenter = center(target)
  const dx = targetCenter.x - sourceCenter.x
  const dy = targetCenter.y - sourceCenter.y
  const distance = Math.hypot(dx, dy)
  if (distance < 1) return null

  let [startBoundary, endBoundary] = [
    sourceSide ? anchors(source)[SIDE_INDEX[sourceSide]] : anchors(source)[0],
    targetSide ? anchors(target)[SIDE_INDEX[targetSide]] : anchors(target)[0],
  ]
  let shortest = Number.POSITIVE_INFINITY
  for (const sourceAnchor of sourceSide ? [startBoundary] : anchors(source)) {
    for (const targetAnchor of targetSide ? [endBoundary] : anchors(target)) {
      const candidate = Math.hypot(targetAnchor.x - sourceAnchor.x, targetAnchor.y - sourceAnchor.y)
      if (candidate < shortest) {
        shortest = candidate
        startBoundary = sourceAnchor
        endBoundary = targetAnchor
      }
    }
  }
  const start = {
    x: startBoundary.x + startBoundary.normal.x * EDGE_GAP,
    y: startBoundary.y + startBoundary.normal.y * EDGE_GAP,
  }
  const end = {
    x: endBoundary.x + endBoundary.normal.x * EDGE_GAP,
    y: endBoundary.y + endBoundary.normal.y * EDGE_GAP,
  }
  const sourceResolvedSide = sourceSide ?? (Object.keys(SIDE_INDEX) as PanelConnectionSide[])
    .find((side) => anchors(source)[SIDE_INDEX[side]].x === startBoundary.x
      && anchors(source)[SIDE_INDEX[side]].y === startBoundary.y)!
  const targetResolvedSide = targetSide ?? (Object.keys(SIDE_INDEX) as PanelConnectionSide[])
    .find((side) => anchors(target)[SIDE_INDEX[side]].x === endBoundary.x
      && anchors(target)[SIDE_INDEX[side]].y === endBoundary.y)!
  return { start, end, sourceSide: sourceResolvedSide, targetSide: targetResolvedSide }
}

const ARROW_LENGTH = 8
const ARROW_HALF_WIDTH = 4

/** An arrowhead whose tip is `end`, pointing into the side the curve enters
 *  by (the curve leaves `end` along that side's normal). */
function arrowhead(end: Point, side: PanelConnectionSide): [Point, Point, Point] {
  const normal = SIDE_NORMAL[side]
  const back = { x: end.x + normal.x * ARROW_LENGTH, y: end.y + normal.y * ARROW_LENGTH }
  const across = { x: -normal.y * ARROW_HALF_WIDTH, y: normal.x * ARROW_HALF_WIDTH }
  return [end, { x: back.x + across.x, y: back.y + across.y }, { x: back.x - across.x, y: back.y - across.y }]
}

/** A stable canvas-space quintic curve between the nearest rectangle edges
 *  (or the given sides), through `waypoint` at its midpoint. */
export function panelConnectionCurve(
  source: Rect,
  target: Rect,
  sourceSide?: PanelConnectionSide,
  targetSide?: PanelConnectionSide,
  waypoint?: Point,
): PanelConnectionCurve | null {
  const connection = resolvePanelConnection(source, target, sourceSide, targetSide)
  if (!connection) return null
  const controls = quinticControlPoints(
    connection.start,
    connection.end,
    connection.sourceSide,
    connection.targetSide,
    waypoint,
  )
  return {
    start: controls[0],
    segments: quinticSegments(controls),
    midpoint: bezierPoint(controls, 0.5),
    arrow: arrowhead(connection.end, connection.targetSide),
  }
}

/** `panelConnectionCurve` as an SVG path. */
export function panelConnectionPath(
  source: Rect,
  target: Rect,
  sourceSide?: PanelConnectionSide,
  targetSide?: PanelConnectionSide,
  waypoint?: Point,
): string | null {
  const curve = panelConnectionCurve(source, target, sourceSide, targetSide, waypoint)
  return curve ? panelConnectionCurvePath(curve) : null
}
