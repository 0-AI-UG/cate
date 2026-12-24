import { describe, expect, it } from 'vitest'
import type { DockNode } from '@workspace/document/contract'
import { MIN_PANE_SIZE, SPLIT_DIVIDER_SIZE, canSplitLayout, canSplitPane, clampSplitDelta } from './sizing'

const stack = (id: string): DockNode => ({ kind: 'stack', id, panels: [] })
const halves: Extract<DockNode, { kind: 'split' }> = {
  kind: 'split', id: 'row', direction: 'horizontal', ratios: [0.5, 0.5], children: [stack('left'), stack('right')],
}
const threePanes = 3 * MIN_PANE_SIZE.width + 2 * SPLIT_DIVIDER_SIZE

describe('dock sizes', () => {
  it('a pane too narrow to halve still splits when the whole row holds three panes', () => {
    const half = (threePanes - SPLIT_DIVIDER_SIZE) / 2
    expect(canSplitPane(half, MIN_PANE_SIZE.height)).toBe(false)
    expect(canSplitLayout(halves, 'right', threePanes, MIN_PANE_SIZE.height)).toBe(true)
  })

  it('does not split when the row, its height or the pane is missing room', () => {
    expect(canSplitLayout(halves, 'right', threePanes - 1, MIN_PANE_SIZE.height)).toBe(false)
    expect(canSplitLayout(halves, 'right', threePanes, MIN_PANE_SIZE.height - 1)).toBe(false)
    expect(canSplitLayout(halves, 'gone', threePanes, MIN_PANE_SIZE.height)).toBe(false)
  })

  it('a dragged divider stops where a pane reaches its smallest width', () => {
    const container = 4 * MIN_PANE_SIZE.width + SPLIT_DIVIDER_SIZE
    expect(clampSplitDelta(halves, 0, 0.1, container)).toBeCloseTo(0.1)
    expect(clampSplitDelta(halves, 0, 0.9, container)).toBeCloseTo(0.25)
    expect(clampSplitDelta(halves, 0, -0.9, container)).toBeCloseTo(-0.25)
    // No room for both: the divider does not move.
    expect(clampSplitDelta(halves, 0, 0.1, MIN_PANE_SIZE.width)).toBe(0)
  })
})
