import { describe, expect, it } from 'vitest'
import { glideSettled, stepGlide, type Glide } from './viewportGlide'

const at = (x: number, y = 0): Glide => ({ position: { x, y }, velocity: { x: 0, y: 0 } })
const target = { x: 100, y: 0 }

function run(glide: Glide, frames: number, frameMs: number): Glide {
  for (let i = 0; i < frames; i++) glide = stepGlide(glide, target, frameMs)
  return glide
}

describe('viewport glide', () => {
  it('starts softly, never overshoots and settles within half a second', () => {
    const first = stepGlide(at(0), target, 1000 / 60)
    expect(first.position.x).toBeGreaterThan(0)
    expect(first.position.x).toBeLessThan(5)
    let glide = at(0)
    for (let i = 0; i < 30; i++) {
      glide = stepGlide(glide, target, 1000 / 60)
      expect(glide.position.x).toBeLessThanOrEqual(100)
    }
    expect(glideSettled(glide, target)).toBe(true)
  })

  it('keeps its pace whatever the frame rate', () => {
    const at60 = run(at(0), 6, 1000 / 60)
    const at120 = run(at(0), 12, 1000 / 120)
    expect(at120.position.x).toBeCloseTo(at60.position.x, 6)
  })

  it('keeps its velocity when the target moves', () => {
    const moving = run(at(0), 5, 1000 / 60)
    const retargeted = stepGlide(moving, { x: 100, y: 100 }, 1000 / 60)
    expect(retargeted.velocity.x).toBeGreaterThan(0)
    expect(retargeted.position.x).toBeGreaterThan(moving.position.x)
  })
})
