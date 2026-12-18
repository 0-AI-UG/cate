import { expect, it } from 'vitest'
import { ZOOM_MAX, ZOOM_MIN } from '../constants'
import { wallpaperHaze } from './haze'

it('thickens as the canvas zooms in, within its bounds', () => {
  expect(wallpaperHaze(ZOOM_MIN)).toBeCloseTo(0.386, 2)
  expect(wallpaperHaze(1)).toBeCloseTo(0.55)
  expect(wallpaperHaze(ZOOM_MAX)).toBeCloseTo(0.7)
  expect(wallpaperHaze(10)).toBe(wallpaperHaze(ZOOM_MAX))
})
