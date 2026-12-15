// How the wallpaper follows the canvas: as a far-away plane. Every view change
// of the canvas (a pan, or a zoom about the cursor) is a scale about a fixed
// point plus a shift; the wallpaper makes the same move at DEPTH strength, so
// it zooms about the same point and pans at a fraction of the speed. It moves
// with the canvas continuously and stops only at its edge. Pure.

import type { Point, Size } from '@workspace/canvas/contract'
import { ZOOM_MAX, ZOOM_MIN } from '../constants'

/** How strongly the wallpaper follows: 0 is fixed, 1 moves with the canvas. */
const DEPTH = 0.12
/** Room to pan at the widest zoom, per side, as a fraction of the viewport. */
const MARGIN = 0.1

const clampZoom = (zoom: number) => Math.min(Math.max(zoom, ZOOM_MIN), ZOOM_MAX)

/** The layer's scale: at most 1, so the image never draws above its laid-out size. */
export function wallpaperScale(zoom: number): number {
  return (clampZoom(zoom) / ZOOM_MAX) ** DEPTH
}

/** The layer's laid-out size in viewports: at the smallest scale it still
 *  covers the viewport with MARGIN to spare on each side. */
export const WALLPAPER_OVERSIZE = (1 + 2 * MARGIN) / wallpaperScale(ZOOM_MIN)

export interface CanvasView { zoom: number; offset: Point }

/** The layer centre's offset from the viewport centre, in px. */
export type WallpaperShift = Point

/** Keeps the scaled layer over the whole viewport. */
function clampShift(shift: WallpaperShift, zoom: number, size: Size): WallpaperShift {
  const half = (WALLPAPER_OVERSIZE * wallpaperScale(zoom)) / 2
  const maxX = Math.max(0, (half - 0.5) * size.width)
  const maxY = Math.max(0, (half - 0.5) * size.height)
  return { x: Math.min(maxX, Math.max(-maxX, shift.x)), y: Math.min(maxY, Math.max(-maxY, shift.y)) }
}

/** The wallpaper's shift after the canvas view moves from `from` to `to`. */
export function followView(shift: WallpaperShift, from: CanvasView, to: CanvasView, size: Size): WallpaperShift {
  // Canvas: screen = world * zoom + offset, so the step is screen' = r * screen + t.
  const r = clampZoom(to.zoom) / clampZoom(from.zoom)
  const tx = to.offset.x - r * from.offset.x
  const ty = to.offset.y - r * from.offset.y
  let next: WallpaperShift
  if (Math.abs(r - 1) < 1e-6) {
    next = { x: shift.x + DEPTH * tx, y: shift.y + DEPTH * ty }
  } else {
    // A zoom about the fixed point c (screen px); the layer zooms about c too.
    const cx = tx / (1 - r) - size.width / 2
    const cy = ty / (1 - r) - size.height / 2
    const rb = wallpaperScale(to.zoom) / wallpaperScale(from.zoom)
    next = { x: cx + (shift.x - cx) * rb, y: cy + (shift.y - cy) * rb }
  }
  return clampShift(next, to.zoom, size)
}

/** Re-fits a shift after the viewport resizes. */
export function fitShift(shift: WallpaperShift, zoom: number, size: Size): WallpaperShift {
  return clampShift(shift, zoom, size)
}

export function wallpaperTransform(shift: WallpaperShift, zoom: number): string {
  return `translate3d(${shift.x.toFixed(2)}px, ${shift.y.toFixed(2)}px, 0) scale(${wallpaperScale(zoom).toFixed(5)})`
}
