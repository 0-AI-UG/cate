// The canvas camera as data. A camera is where the view looks (`Shot`: the
// canvas point at the middle of the view, and the zoom), independent of the
// view's size, so a move asked for while another is under way, or before the
// view has a size, still means the same thing when it lands.
//
// A move is a critically damped spring over the shot, the centre in canvas
// units and the zoom on a log scale, so pan and zoom travel together and
// arrive together. It is stepped by elapsed time, so a dropped frame does not
// change its pace, and keeps its velocity when the target changes mid-move,
// so a new target bends the path instead of restarting it. It starts and ends
// softly and never overshoots.

import type { Point, Size } from '@workspace/canvas/contract'

export interface Shot {
  /** The canvas point at the middle of the view. */
  center: Point
  zoom: number
}

/** The camera as the view draws it: zoom and the view offset of canvas 0,0. */
export interface Camera {
  zoom: number
  offset: Point
}

export interface CameraMotion {
  shot: Shot
  /** Canvas units per second for the centre, log-zoom per second for zoom. */
  velocity: { x: number; y: number; zoom: number }
}

/** Angular frequency (1/s): settles in about a third of a second. */
const FREQUENCY = 32
/** Longest step, two frames at 60 Hz: one dropped frame keeps the pace, and
 *  after a stall (a panel being created) the move resumes instead of jumping. */
const MAX_STEP_MS = 34

export const STILL = { x: 0, y: 0, zoom: 0 } as const

export function shotOf(camera: Camera, size: Size): Shot {
  return {
    center: { x: (size.width / 2 - camera.offset.x) / camera.zoom, y: (size.height / 2 - camera.offset.y) / camera.zoom },
    zoom: camera.zoom,
  }
}

export function cameraOf(shot: Shot, size: Size): Camera {
  return {
    zoom: shot.zoom,
    offset: { x: size.width / 2 - shot.center.x * shot.zoom, y: size.height / 2 - shot.center.y * shot.zoom },
  }
}

/** The motion `elapsedMs` later. */
export function stepCamera(motion: CameraMotion, target: Shot, elapsedMs: number): CameraMotion {
  const dt = Math.min(Math.max(0, elapsedMs), MAX_STEP_MS) / 1000
  const decay = Math.exp(-FREQUENCY * dt)
  const axis = (position: number, velocity: number, to: number): [number, number] => {
    const offset = position - to
    const c = velocity + FREQUENCY * offset
    return [to + (offset + c * dt) * decay, (velocity - FREQUENCY * c * dt) * decay]
  }
  const [x, vx] = axis(motion.shot.center.x, motion.velocity.x, target.center.x)
  const [y, vy] = axis(motion.shot.center.y, motion.velocity.y, target.center.y)
  const [logZoom, vz] = axis(Math.log(motion.shot.zoom), motion.velocity.zoom, Math.log(target.zoom))
  return { shot: { center: { x, y }, zoom: Math.exp(logZoom) }, velocity: { x: vx, y: vy, zoom: vz } }
}

/** Close enough, and slow enough, to land on the target: under half a
 *  screen pixel off and moving under 20 pixels a second. */
export function cameraSettled(motion: CameraMotion, target: Shot, size: Size): boolean {
  const { shot, velocity } = motion
  const zoom = target.zoom
  const span = Math.max(size.width, size.height, 1)
  const zoomRatio = Math.abs(Math.log(shot.zoom) - Math.log(zoom))
  return Math.abs(shot.center.x - target.center.x) * zoom < 0.5
    && Math.abs(shot.center.y - target.center.y) * zoom < 0.5
    && zoomRatio * span < 0.5
    && Math.abs(velocity.x) * zoom < 20
    && Math.abs(velocity.y) * zoom < 20
    && Math.abs(velocity.zoom) * span < 20
}
