import { describe, expect, it } from 'vitest'
import { cameraOf, cameraSettled, shotOf, stepCamera, STILL, type CameraMotion, type Shot } from './camera'

const size = { width: 1000, height: 800 }
const at = (x: number, zoom = 1): CameraMotion => ({ shot: { center: { x, y: 0 }, zoom }, velocity: { ...STILL } })
const target: Shot = { center: { x: 100, y: 0 }, zoom: 1 }

function run(motion: CameraMotion, to: Shot, frames: number, frameMs: number): CameraMotion {
  for (let i = 0; i < frames; i++) motion = stepCamera(motion, to, frameMs)
  return motion
}

describe('canvas camera', () => {
  it('converts between a shot and the offset the view draws', () => {
    const camera = { zoom: 2, offset: { x: 100, y: -40 } }
    expect(cameraOf(shotOf(camera, size), size)).toEqual(camera)
  })

  it('starts softly, never overshoots and settles within half a second', () => {
    const first = stepCamera(at(0), target, 1000 / 60)
    expect(first.shot.center.x).toBeGreaterThan(0)
    expect(first.shot.center.x).toBeLessThan(12)
    let motion = at(0)
    for (let i = 0; i < 30; i++) {
      motion = stepCamera(motion, target, 1000 / 60)
      expect(motion.shot.center.x).toBeLessThanOrEqual(100)
    }
    expect(cameraSettled(motion, target, size)).toBe(true)
  })

  it('pans and zooms together and arrives at both at once', () => {
    const to: Shot = { center: { x: 400, y: 300 }, zoom: 0.25 }
    let motion = at(0, 1)
    for (let i = 0; i < 6; i++) motion = stepCamera(motion, to, 1000 / 60)
    const panned = motion.shot.center.x / 400
    const zoomed = Math.log(motion.shot.zoom) / Math.log(0.25)
    expect(panned).toBeCloseTo(zoomed, 6)
    expect(cameraSettled(run(motion, to, 30, 1000 / 60), to, size)).toBe(true)
  })

  it('settles a full viewport pan and 2x zoom within a third of a second', () => {
    const to = { center: { x: 1000, y: 0 }, zoom: 0.5 }
    expect(cameraSettled(run(at(0), to, 20, 1000 / 60), to, size)).toBe(true)
  })

  it('keeps its pace whatever the frame rate', () => {
    const at60 = run(at(0), target, 6, 1000 / 60)
    const at120 = run(at(0), target, 12, 1000 / 120)
    expect(at120.shot.center.x).toBeCloseTo(at60.shot.center.x, 6)
  })

  it('keeps its pace through one dropped frame, and resumes after a stall instead of jumping', () => {
    const moving = run(at(0), target, 1, 1000 / 60)
    expect(stepCamera(moving, target, 2000 / 60).shot.center.x).toBeCloseTo(run(moving, target, 2, 1000 / 60).shot.center.x, 6)
    expect(stepCamera(at(0), target, 500).shot.center.x).toBeLessThan(35)
  })

  it('keeps its velocity when the target moves', () => {
    const moving = run(at(0), target, 5, 1000 / 60)
    const retargeted = stepCamera(moving, { center: { x: 100, y: 100 }, zoom: 1 }, 1000 / 60)
    expect(retargeted.velocity.x).toBeGreaterThan(0)
    expect(retargeted.shot.center.x).toBeGreaterThan(moving.shot.center.x)
  })
})
