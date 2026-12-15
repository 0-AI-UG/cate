import { describe, expect, it } from 'vitest'
import { ZOOM_MAX, ZOOM_MIN } from '../constants'
import { followView, WALLPAPER_OVERSIZE, wallpaperScale, type CanvasView, type WallpaperShift } from './parallax'

const size = { width: 1600, height: 1000 }

/** A canvas zoom about a screen point, as the canvas store does it. */
function zoomAbout(view: CanvasView, zoom: number, at: { x: number; y: number }): CanvasView {
  const r = zoom / view.zoom
  return { zoom, offset: { x: at.x - (at.x - view.offset.x) * r, y: at.y - (at.y - view.offset.y) * r } }
}

/** Where a point of the wallpaper (in its own unscaled px from its centre) lands on screen. */
function onScreen(shift: WallpaperShift, zoom: number, p: { x: number; y: number }) {
  const s = wallpaperScale(zoom)
  return { x: size.width / 2 + shift.x + p.x * s, y: size.height / 2 + shift.y + p.y * s }
}

const covers = (shift: WallpaperShift, zoom: number) => {
  const half = (WALLPAPER_OVERSIZE * wallpaperScale(zoom)) / 2
  return Math.abs(shift.x) <= (half - 0.5) * size.width + 1e-6 && Math.abs(shift.y) <= (half - 0.5) * size.height + 1e-6
}

describe('followView', () => {
  it('pans at a steady fraction of the canvas, linearly', () => {
    const view = { zoom: 1, offset: { x: 0, y: 0 } }
    const a = followView({ x: 0, y: 0 }, view, { zoom: 1, offset: { x: 100, y: -50 } }, size)
    const b = followView(a, { zoom: 1, offset: { x: 100, y: -50 } }, { zoom: 1, offset: { x: 200, y: -100 } }, size)
    expect(a.x).toBeGreaterThan(0)
    expect(a.y).toBeLessThan(0)
    expect(b.x).toBeCloseTo(2 * a.x)
    expect(b.y).toBeCloseTo(2 * a.y)
  })

  it('zooms about the same point as the canvas', () => {
    const cursor = { x: 1200, y: 300 }
    const from = { zoom: 1, offset: { x: -40, y: 25 } }
    const to = zoomAbout(from, 1.6, cursor)
    const shift = followView({ x: 0, y: 0 }, from, to, size)
    // The wallpaper point under the cursor stays under it.
    const s0 = wallpaperScale(from.zoom)
    const under = { x: (cursor.x - size.width / 2) / s0, y: (cursor.y - size.height / 2) / s0 }
    const after = onScreen(shift, to.zoom, under)
    expect(after.x).toBeCloseTo(cursor.x)
    expect(after.y).toBeCloseTo(cursor.y)
  })

  it('never shows an edge and never draws the image above its size', () => {
    let view: CanvasView = { zoom: 1, offset: { x: 0, y: 0 } }
    let shift: WallpaperShift = { x: 0, y: 0 }
    let seed = 7
    const rand = () => ((seed = (seed * 16807) % 2147483647) / 2147483647)
    for (let i = 0; i < 2000; i++) {
      const next = rand() < 0.5
        ? { zoom: view.zoom, offset: { x: view.offset.x + (rand() - 0.5) * 4000, y: view.offset.y + (rand() - 0.5) * 4000 } }
        : zoomAbout(view, Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, view.zoom * (0.5 + rand()))), { x: rand() * size.width, y: rand() * size.height })
      shift = followView(shift, view, next, size)
      view = next
      expect(wallpaperScale(view.zoom)).toBeLessThanOrEqual(1)
      expect(covers(shift, view.zoom)).toBe(true)
    }
  })
})
