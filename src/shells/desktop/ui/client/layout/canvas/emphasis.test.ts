import { describe, expect, it } from 'vitest'
import { EMPHASIS_ORDER, layeredEmphasisOf, strongestEmphasis } from './emphasis'
import { canMoveNode } from './rules'

describe('node emphasis', () => {
  it('shows the strongest kind that applies', () => {
    expect(strongestEmphasis({})).toBeNull()
    expect(strongestEmphasis({ selected: true, connected: true })).toBe('selected')
    expect(strongestEmphasis({ focused: true, dropTarget: true })).toBe('dropTarget')
    expect(strongestEmphasis({ worktree: true, peek: true, focused: true })).toBe('worktree')
    expect(EMPHASIS_ORDER[0]).toBe('dropTarget')
  })

  it('reads the strongest kind other layers give a node', () => {
    const layers = {
      connections: { kind: 'connected' as const, ids: ['a', 'b'] },
      drag: { kind: 'dropTarget' as const, ids: ['b'] },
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
