export const ZOOM_MIN = 0.3
export const ZOOM_MAX = 3.0
export const ZOOM_DEFAULT = 1.0
/** How far one zoom in or out (button, shortcut) moves the zoom. */
export const ZOOM_STEP = 0.1

/** View-space pixels the canvas pans per Shift+Arrow keystroke. */
export const PAN_STEP = 120

/** Node corner radius in canvas px.
 *  Inset tabs derive their smaller radius from this value. */
export const NODE_CORNER_RADIUS = 9

export function clampZoom(zoom: number): number {
  return Math.min(Math.max(zoom, ZOOM_MIN), ZOOM_MAX)
}
