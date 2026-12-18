import { clampZoom, ZOOM_MAX } from '../constants'

const HAZE_DEFAULT = 0.55
const HAZE_RANGE = 0.15

/** Opacity of the haze over the wallpaper: 0.55 at 100% zoom, up to 0.15 more
 *  when zoomed in and less when zoomed out. */
export function wallpaperHaze(zoom: number): number {
  return HAZE_DEFAULT + (HAZE_RANGE * Math.log(clampZoom(zoom))) / Math.log(ZOOM_MAX)
}
