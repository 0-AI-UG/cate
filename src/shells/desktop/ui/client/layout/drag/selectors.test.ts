import { describe, expect, it } from 'vitest'
import { selectGhostedNodes } from './selectors'
import type { DragSource, DropTarget } from './types'

const nodeSource: DragSource = {
  workspaceId: 'ws',
  panelId: 'p1',
  origin: {
    kind: 'canvas-node',
    canvasId: 'c1',
    nodeId: 'n1',
  },
}

const reposition = (x: number, y: number) => ({ kind: 'canvas-reposition', origin: { x, y } }) as unknown as DropTarget

describe('selectGhostedNodes', () => {
  it('ghosts the dragged node where the commit will put it', () => {
    expect(selectGhostedNodes({ isDragging: true, source: nodeSource, target: reposition(130, 90), pendingDetach: [] }))
      .toEqual({ n1: { x: 130, y: 90 } })
  })

  it('keeps it hidden with no preview while the ghost is off this canvas', () => {
    expect(selectGhostedNodes({ isDragging: true, source: nodeSource, target: null, pendingDetach: [] }))
      .toEqual({ n1: null })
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
    expect(selectGhostedNodes({ isDragging: false, source: nodeSource, target: null, pendingDetach: [] })).toEqual({})
  })
})
