// The weights in the repository belong to the examples and the features in it.

import { expect, it } from 'vitest'
import { examples } from './examples.mjs'
import { decisions, loadCate } from './train.mjs'

it('offers first what the example canvases did, on variations it was not trained on', async () => {
  const cate = await loadCate()
  const spots = examples(4, 3).flatMap((example) => decisions(cate, example).spots)
  const right = spots.filter(({ space, hints, size, fixedSize, at }) => {
    const { point } = cate.bestSpot(space, size, hints, fixedSize)
    return Math.hypot(point.x - at.origin.x, point.y - at.origin.y) < 60
  })
  expect(spots.length).toBeGreaterThan(100)
  expect(right.length / spots.length).toBeGreaterThan(0.95)
}, 30_000)
