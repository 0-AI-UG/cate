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

  it('follows from the pane in a split panel, so two computers agree there too', () => {
    const beside = { kind: 'split', id: 'x', direction: 'horizontal', ratios: [0.25, 0.75], children: [stack('a', ['p2']), stack('b', ['p1'])] }
    // 719 of 720 units shared out, less the divider.
    expect(canvasGridOf(doc(beside), 'p1')).toEqual({ cols: 74, rows: 30 })
    const below = { kind: 'split', id: 'y', direction: 'vertical', ratios: [0.5, 0.5], children: [stack('c', ['p3']), beside] }
    expect(canvasGridOf(doc(below), 'p1')).toEqual({ cols: 74, rows: 14 })
  })

  it('is left to each view in a dock', () => {
    const windows = { ...doc(stack('s', ['p2'])), windows: { main: { id: 'main', kind: 'main', panels: ['p1'] } } } as unknown as WorkspaceDocument
    expect(canvasGridOf(windows, 'p1')).toBeNull()
  })
})
