import { describe, expect, it } from 'vitest'
import { createDocument, type WorkspaceDocument } from '@workspace/document/contract'
import { canvasGridOf } from './grid'

const doc = (dock: unknown): WorkspaceDocument => ({
  ...createDocument(),
  panels: { p1: { id: 'p1', type: 'terminal', title: 'Terminal', fields: {} } },
  canvases: { c: { id: 'c', nodes: { n: { id: 'n', rect: { origin: { x: 0, y: 0 }, size: { width: 722, height: 448 } }, dock } } } },
}) as unknown as WorkspaceDocument

const stack = (id: string, panels: string[]) => ({ kind: 'stack', id, panels, activeId: panels[0] })

describe('canvas grid', () => {
  it('follows from the size of the canvas panel, tabbed or not', () => {
    expect(canvasGridOf(doc(stack('s', ['p1'])), 'p1')).toEqual({ cols: 100, rows: 30 })
    expect(canvasGridOf(doc(stack('s', ['p2', 'p1'])), 'p1')).toEqual({ cols: 100, rows: 30 })
  })

  it('is left to each view in a split panel', () => {
    const split = { kind: 'split', id: 'x', direction: 'horizontal', ratios: [0.5, 0.5], children: [stack('a', ['p1']), stack('b', ['p2'])] }
    expect(canvasGridOf(doc(split), 'p1')).toBeNull()
  })
})
