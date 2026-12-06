import { describe, expect, it } from 'vitest'
import { EMPHASIS_ORDER, layeredEmphasisOf, nodeEmphasis } from './emphasis'
import { canMoveNode } from './rules'

describe('node emphasis', () => {
  it('shows the strongest kind that applies', () => {
    expect(nodeEmphasis({})).toBeNull()
    expect(nodeEmphasis({ selected: true, connected: true })).toBe('selected')
    expect(nodeEmphasis({ focused: true, dropTarget: true })).toBe('dropTarget')
    expect(nodeEmphasis({ worktree: true, peek: true, focused: true })).toBe('worktree')
    expect(EMPHASIS_ORDER[0]).toBe('dropTarget')
  })

  it('reads the strongest kind other layers give a node', () => {
    const layers = {
      connections: { kind: 'connected' as const, nodeIds: ['a', 'b'] },
      drag: { kind: 'dropTarget' as const, nodeIds: ['b'] },
    }
    expect(layeredEmphasisOf(layers, 'a')).toBe('connected')
    expect(layeredEmphasisOf(layers, 'b')).toBe('dropTarget')
    expect(layeredEmphasisOf(layers, 'c')).toBeNull()
  })
})

describe('canMoveNode', () => {
  it('refuses locked and missing nodes', () => {
    expect(canMoveNode({ isLocked: false })).toBe(true)
    expect(canMoveNode({ isLocked: true })).toBe(false)
    expect(canMoveNode(undefined)).toBe(false)
  })
})
