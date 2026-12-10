import { describe, expect, it } from 'vitest'
import { selectGhostedNodes } from './selectors'
import type { DragSource, DropTarget } from './types'

const groupSource: DragSource = {
  workspaceId: 'ws',
  panelId: 'p1',
  origin: {
    kind: 'canvas-node',
    canvasId: 'c1',
    nodeId: 'n1',
    startOrigin: { x: 100, y: 100 },
    members: [{ nodeId: 'n2', startOrigin: { x: 500, y: 140 } }],
  },
}

const reposition = (x: number, y: number) => ({ kind: 'canvas-reposition', origin: { x, y } }) as unknown as DropTarget

describe('selectGhostedNodes', () => {
  it('ghosts every member of a group drag, offset like the commit moves them', () => {
    expect(selectGhostedNodes({ isDragging: true, source: groupSource, target: reposition(130, 90), pendingDetach: [] }))
      .toEqual({ n1: { x: 130, y: 90 }, n2: { x: 530, y: 130 } })
  })

  it('keeps the group hidden with no preview while the ghost is off this canvas', () => {
    expect(selectGhostedNodes({ isDragging: true, source: groupSource, target: null, pendingDetach: [] }))
      .toEqual({ n1: null, n2: null })
  })

  it('keeps a node hidden while its detach settles, and ignores dock-tab detaches', () => {
    expect(selectGhostedNodes({
      isDragging: false,
      source: null,
      target: null,
      pendingDetach: [{ panelId: 'p1', nodeId: 'n1' }, { panelId: 'p3', nodeId: null }],
    })).toEqual({ n1: null })
  })

  it('ghosts nothing when idle', () => {
    expect(selectGhostedNodes({ isDragging: false, source: groupSource, target: null, pendingDetach: [] })).toEqual({})
  })
})
