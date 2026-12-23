import { describe, expect, it } from 'vitest'
import type { Rect } from '@workspace/canvas/contract'
import {
  panelConnectionAnchor,
  panelConnectionCurve,
  panelConnectionPath,
  panelPlacementAtConnectionEnd,
} from './connections'

const rect = (x: number, y: number, width = 100, height = 80): Rect => ({
  origin: { x, y },
  size: { width, height },
})

describe('panelConnectionPath', () => {
  it('connects horizontal rectangles at their facing edges', () => {
    const path = panelConnectionPath(rect(0, 0), rect(300, 0))!
    expect(path).toMatch(/^M 100 40 C /)
    expect(path).toMatch(/, 300 40$/)
    expect(path.match(/ C /g)).toHaveLength(4)
  })

  it('connects vertical rectangles at their facing edges', () => {
    const path = panelConnectionPath(rect(0, 0), rect(0, 240))
    expect(path).toMatch(/^M 50 80 C /)
    expect(path).toMatch(/, 50 240$/)
  })

  it('anchors diagonal connections at the middle of a side', () => {
    const path = panelConnectionPath(rect(0, 0), rect(220, 160))
    expect(path).toMatch(/^M 100 40 C /)
    expect(path).toMatch(/, 220 200$/)
  })

  it('does not invent a direction for coincident rectangles', () => {
    expect(panelConnectionPath(rect(10, 20), rect(10, 20))).toBeNull()
  })

  it('keeps a declared connection attached to its selected ports', () => {
    const path = panelConnectionPath(rect(0, 0), rect(300, 0), 'bottom', 'top')
    expect(path).toMatch(/^M 50 80 C /)
    expect(path).toMatch(/, 350 0$/)
  })

  it('positions horizontal UI at the midpoint of the rendered curve', () => {
    expect(panelConnectionCurve(rect(0, 0), rect(300, 0))?.midpoint).toEqual({ x: 200, y: 40 })
  })

  it('routes the curve through a moved relationship waypoint', () => {
    const waypoint = { x: 180, y: 140 }
    expect(panelConnectionCurve(rect(0, 0), rect(300, 0), undefined, undefined, waypoint)?.midpoint).toEqual(waypoint)
    expect(panelConnectionPath(rect(0, 0), rect(300, 0), undefined, undefined, waypoint))
      .toContain(', 180 140 C ')
  })

  it('places the chosen port at the endpoint and changes sides around obstacles', () => {
    const end = { x: 300, y: 300 }
    const size = { width: 100, height: 80 }
    const open = panelPlacementAtConnectionEnd(end, size, [], 'left')
    expect(open.side).toBe('left')
    expect(panelConnectionAnchor({ origin: open.origin, size }, open.side)).toEqual(end)

    const obstructed = panelPlacementAtConnectionEnd(end, size, [rect(300, 200, 200, 200)], 'left')
    expect(obstructed.side).toBe('right')
    expect(panelConnectionAnchor({ origin: obstructed.origin, size }, obstructed.side)).toEqual(end)

    const nearRightEdge = panelPlacementAtConnectionEnd(end, size, [], 'left', rect(0, 0, 340, 600))
    expect(nearRightEdge.side).toBe('right')
    expect(panelConnectionAnchor({ origin: nearRightEdge.origin, size }, nearRightEdge.side)).toEqual(end)
  })
})
