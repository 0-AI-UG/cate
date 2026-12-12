// The camera's glide to a point: a critically damped spring. It is stepped by
// elapsed time, so a dropped frame does not change its pace, and it keeps its
// velocity when the target moves mid-glide, so a new target bends the path
// instead of breaking it. It starts and ends softly and never overshoots.

import type { Point } from '@workspace/canvas/contract'

/** Angular frequency (1/s): settles in about a third of a second. */
const FREQUENCY = 20
/** Longest step: a long stall resumes instead of jumping to the end. */
const MAX_STEP_MS = 64

export interface Glide {
  position: Point
  velocity: Point
}

/** The glide `elapsedMs` later. */
export function stepGlide(glide: Glide, target: Point, elapsedMs: number): Glide {
  const dt = Math.min(Math.max(0, elapsedMs), MAX_STEP_MS) / 1000
  const decay = Math.exp(-FREQUENCY * dt)
  const axis = (position: number, velocity: number, to: number): [number, number] => {
    const offset = position - to
    const c = velocity + FREQUENCY * offset
    return [to + (offset + c * dt) * decay, (velocity - FREQUENCY * c * dt) * decay]
  }
  const [x, vx] = axis(glide.position.x, glide.velocity.x, target.x)
  const [y, vy] = axis(glide.position.y, glide.velocity.y, target.y)
  return { position: { x, y }, velocity: { x: vx, y: vy } }
}

/** Close enough, and slow enough, to land on the target. */
export function glideSettled(glide: Glide, target: Point): boolean {
  return Math.abs(glide.position.x - target.x) < 0.5 && Math.abs(glide.position.y - target.y) < 0.5
    && Math.abs(glide.velocity.x) < 20 && Math.abs(glide.velocity.y) < 20
}
