// The canvas wallpaper: one per device, the `canvasBackgroundImagePath` client
// setting. It is a bundled wallpaper (`builtin:<id>`), the path of an uploaded
// image the shell copied into its managed folder, or empty for none.

import type { CanvasBackgroundData } from '@shells/desktop/contract'
import headland from './assets/headland-4k.webp'
import headlandThumb from './assets/headland-4k-thumb.webp'
import mesa from './assets/mesa-4k.webp'
import mesaThumb from './assets/mesa-4k-thumb.webp'
import delta from './assets/delta-4k.webp'
import deltaThumb from './assets/delta-4k-thumb.webp'
import tarn from './assets/tarn-4k.webp'
import tarnThumb from './assets/tarn-4k-thumb.webp'
import hillside from './assets/hillside.webp'
import hillsideThumb from './assets/hillside-thumb.webp'

export const BUILTIN_WALLPAPER_PREFIX = 'builtin:'

export interface BuiltinWallpaper {
  /** Stable id in the stored setting value (`builtin:<id>`). */
  id: string
  name: string
  /** The full image, for the backdrop. */
  url: string
  /** A small copy, for the settings swatch. */
  thumbUrl: string
}

export const BUILTIN_WALLPAPERS: readonly BuiltinWallpaper[] = [
  { id: 'headland', name: 'Headland', url: headland, thumbUrl: headlandThumb },
  { id: 'mesa', name: 'Mesa', url: mesa, thumbUrl: mesaThumb },
  { id: 'delta', name: 'Delta', url: delta, thumbUrl: deltaThumb },
  { id: 'tarn', name: 'Tarn', url: tarn, thumbUrl: tarnThumb },
  { id: 'hillside', name: 'Hillside', url: hillside, thumbUrl: hillsideThumb },
]

export function builtinWallpaper(path: string): BuiltinWallpaper | undefined {
  if (!path.startsWith(BUILTIN_WALLPAPER_PREFIX)) return undefined
  const id = path.slice(BUILTIN_WALLPAPER_PREFIX.length)
  return BUILTIN_WALLPAPERS.find((w) => w.id === id)
}

/** What the shell offers for uploaded wallpapers. */
export interface CanvasBackgroundPort {
  /** Shows a picker and copies the image into the managed folder; its path,
   *  or null when cancelled or refused. */
  pickImage(): Promise<string | null>
  /** An uploaded wallpaper's bytes, or null when unreadable. */
  readImage(path: string): Promise<CanvasBackgroundData | null>
}

let port: CanvasBackgroundPort | null = null

export function installCanvasBackgroundPort(next: CanvasBackgroundPort | null): void {
  port = next
}

/** Null on a client without uploads: only bundled wallpapers show. */
export function canvasBackgroundPort(): CanvasBackgroundPort | null {
  return port
}
