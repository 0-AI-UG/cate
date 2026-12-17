import { describe, expect, it } from 'vitest'
import { areaAt, areaContents, areaOfRect, isWithinArea, parentArea } from './areas'
import { rect } from './geometry'

const outer = { id: 'outer', rect: rect(0, 0, 1000, 1000) }
const inner = { id: 'inner', rect: rect(100, 100, 300, 300) }
const deeper = { id: 'deeper', rect: rect(150, 150, 100, 100) }
const apart = { id: 'apart', rect: rect(2000, 0, 300, 300) }
const areas = [outer, inner, deeper, apart]

describe('areas', () => {
  it('finds the smallest area holding a point', () => {
    expect(areaAt(areas, { x: 200, y: 200 })?.id).toBe('deeper')
    expect(areaAt(areas, { x: 350, y: 350 })?.id).toBe('inner')
    expect(areaAt(areas, { x: 900, y: 900 })?.id).toBe('outer')
    expect(areaAt(areas, { x: 1500, y: 0 })).toBeNull()
    expect(areaAt(areas, { x: 200, y: 200 }, 'deeper')?.id).toBe('inner')
  })

  it('places a rect by its center', () => {
    expect(areaOfRect(areas, rect(-500, 300, 2000, 10))?.id).toBe('outer')
  })

  it('nests areas by size and position', () => {
    expect(parentArea(areas, deeper)?.id).toBe('inner')
    expect(parentArea(areas, inner)?.id).toBe('outer')
    expect(parentArea(areas, outer)).toBeNull()
    expect(isWithinArea(areas, deeper, 'outer')).toBe(true)
    expect(isWithinArea(areas, apart, 'outer')).toBe(false)
  })

  it('moves what is inside an area, nested areas included', () => {
    const items = [
      { id: 'a', rect: rect(160, 160, 10, 10) },
      { id: 'b', rect: rect(800, 800, 10, 10) },
      { id: 'c', rect: rect(2100, 100, 10, 10) },
    ]
    const contents = areaContents(areas, 'outer', items)
    expect(contents.items.map((i) => i.id)).toEqual(['a', 'b'])
    expect(contents.areas.map((a) => a.id)).toEqual(['inner', 'deeper'])
    expect(areaContents(areas, 'inner', items).items.map((i) => i.id)).toEqual(['a'])
  })
})
