// Canvas areas as geometry: which area a point, node or note is in, and what
// moves with an area. Membership is derived from position, never stored. Pure.

import { rectCenter, rectHolds, type Point, type Rect } from './geometry'

export interface AreaLike {
  id: string
  rect: Rect
}

/** Where relations meet an area, as an empty rect: `in` halfway down its left
 *  edge, `out` halfway down its right one. */
export function areaPortRect(area: Rect, port: 'in' | 'out'): Rect {
  return {
    origin: { x: area.origin.x + (port === 'out' ? area.size.width : 0), y: area.origin.y + area.size.height / 2 },
    size: { width: 0, height: 0 },
  }
}

const size = (r: Rect) => r.size.width * r.size.height

/** Areas in drawing order: larger ones first, so a nested area is on top. */
export function largestFirst<A extends AreaLike>(areas: readonly A[]): A[] {
  return [...areas].sort((a, b) => size(b.rect) - size(a.rect))
}

/** The smallest area that contains `point`, or null. Ties go to the area
 *  listed last (the newer one). */
export function areaAt<A extends AreaLike>(areas: Iterable<A>, point: Point, except?: string): A | null {
  let best: A | null = null
  for (const area of areas) {
    if (area.id === except || !rectHolds(area.rect, point)) continue
    if (!best || size(area.rect) <= size(best.rect)) best = area
  }
  return best
}

/** The area a node or note with this rect is in: the one holding its center. */
export function areaOfRect<A extends AreaLike>(areas: Iterable<A>, rect: Rect): A | null {
  return areaAt(areas, rectCenter(rect))
}

/** The area an area sits in: the smallest larger area holding its center. */
export function parentArea<A extends AreaLike>(areas: readonly A[], area: AreaLike): A | null {
  const larger = areas.filter((other) => other.id !== area.id && size(other.rect) > size(area.rect))
  return areaAt(larger, rectCenter(area.rect))
}

/** Whether `area` is `ancestor` or lies inside it, through nested areas. */
export function isWithinArea(areas: readonly AreaLike[], area: AreaLike | null, ancestorId: string): boolean {
  const seen = new Set<string>()
  for (let at = area; at && !seen.has(at.id); at = parentArea(areas, at)) {
    if (at.id === ancestorId) return true
    seen.add(at.id)
  }
  return false
}

/** What moves with an area: the items (nodes, notes) and the nested areas
 *  whose own area is it or lies inside it. */
export function areaContents<T extends AreaLike>(areas: readonly AreaLike[], areaId: string, items: readonly T[]): { items: T[]; areas: AreaLike[] } {
  return {
    items: items.filter((item) => isWithinArea(areas, areaOfRect(areas, item.rect), areaId)),
    areas: areas.filter((area) => area.id !== areaId && isWithinArea(areas, area, areaId)),
  }
}
