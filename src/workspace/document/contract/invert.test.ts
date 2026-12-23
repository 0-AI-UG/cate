import { describe, expect, it } from 'vitest'
import { rect } from '@workspace/canvas/contract'
import { applyOp } from './apply'
import { applicable, invertOp } from './invert'
import type { CanvasDockRef, DocBatch, DocChange, PlaceTarget } from './ops'
import { createDocument, MAIN_WINDOW, type PanelRecord, type PanelType, type WorkspaceDocument } from './schema'

type Doc = WorkspaceDocument
const N1: CanvasDockRef = { canvasId: 'canvas-cv', nodeId: 'n1' }
const R = rect(0, 0, 400, 300)

const record = (id: string, type: PanelType = 'terminal'): PanelRecord =>
  ({ id, type, title: id, fields: {}, ...(type === 'canvas' ? { canvasId: `canvas-${id}` } : {}) })
const tab = (stackId: string, dock: CanvasDockRef = N1): PlaceTarget => ({ to: 'stack', dock, stackId })
const win = (windowId: string = MAIN_WINDOW, after?: string | null): PlaceTarget => ({ to: 'window', windowId, ...(after !== undefined ? { after } : {}) })
const add = (id: string, at: PlaceTarget, type: PanelType = 'terminal'): DocChange => ({ kind: 'addPanel', record: record(id, type), at })

function build(...changes: DocChange[]): Doc {
  const result = applyOp(createDocument(), { kind: 'batch', changes })
  if (result.error) throw new Error(result.error.message)
  return result.doc
}

let n = 0
const newId = () => `new-${++n}`

/** Apply, invert, apply the inverse: back to where it started. */
function roundTrip(before: Doc, change: DocChange): DocChange[] {
  const after = applyOp(before, change)
  expect(after.error).toBeUndefined()
  const inverse = invertOp(before, change, newId)
  const undone = applyOp(after.doc, { kind: 'batch', changes: inverse })
  expect(undone.error).toBeUndefined()
  expect(undone.doc).toEqual(before)
  return inverse
}

// main: [a, b, cv]; canvas panel cv's canvas has node
// n1: H(p1)[s1(x, y), V(p2)[s2(c), s3(d)]] with ratios set, and n2(z);
// detached w1(w).
function sample(): Doc {
  return build(
    add('a', win()), add('b', win()), add('cv', win(), 'canvas'),
    add('x', { to: 'canvas', canvasId: 'canvas-cv', nodeId: 'n1', stackId: 's1', rect: R }),
    add('y', tab('s1')),
    add('c', { to: 'split', dock: N1, beside: 's1', side: 'right', stackId: 's2', splitId: 'p1' }),
    add('d', { to: 'split', dock: N1, beside: 's2', side: 'bottom', stackId: 's3', splitId: 'p2' }),
    { kind: 'setSplitRatio', splitId: 'p1', ratios: [0.7, 0.3] },
    { kind: 'setSplitRatio', splitId: 'p2', ratios: [0.2, 0.8] },
    add('z', { to: 'canvas', canvasId: 'canvas-cv', nodeId: 'n2', stackId: 'sn2', rect: rect(500, 0, 300, 200) }),
    add('w', win('w1')),
    { kind: 'addRelation', relation: { id: 'r1', from: { kind: 'panel', id: 'a' }, to: { kind: 'panel', id: 'x' }, fromSide: 'left' } },
    { kind: 'setWorktree', worktree: { id: 'wt', path: '/r/wt', color: '#fff', status: 'ready' } },
  )
}

describe('invertOp', () => {
  it('undoes addPanel with removePanels', () => {
    expect(roundTrip(sample(), add('e', tab('s2')))).toEqual([{ kind: 'removePanels', ids: ['e'] }])
  })

  it('undoes a removal: records, placement, emptied stacks and splits, ratios, relations', () => {
    const doc = sample()
    roundTrip(doc, { kind: 'removePanels', ids: ['c'] })
    roundTrip(doc, { kind: 'removePanels', ids: ['a', 'd', 'w'] })
    roundTrip(doc, { kind: 'removePanels', ids: ['x'] })
  })

  it('undoes removing a canvas panel: canvas, nodes and rects come back', () => {
    roundTrip(sample(), { kind: 'removePanels', ids: ['cv'] })
  })

  it('undoes moves out of stacks, splits, nodes, windows and window lists', () => {
    const doc = sample()
    roundTrip(doc, { kind: 'placePanel', id: 'c', at: tab('s1') })
    roundTrip(doc, { kind: 'placePanel', id: 'y', at: { to: 'stack', dock: N1, stackId: 's1', after: null } })
    roundTrip(doc, { kind: 'placePanel', id: 'z', at: tab('s3') })
    roundTrip(doc, { kind: 'placePanel', id: 'w', at: tab('s2') })
    roundTrip(doc, { kind: 'placePanel', id: 'd', at: win('w2') })
    roundTrip(doc, { kind: 'placePanel', id: 'a', at: { to: 'split', dock: N1, beside: 'p1', side: 'bottom', stackId: 's9', splitId: 'p9' } })
    roundTrip(doc, { kind: 'placePanel', id: 'a', at: win('w1') })
    roundTrip(doc, { kind: 'placePanel', id: 'b', at: win(MAIN_WINDOW, null) })
    roundTrip(doc, { kind: 'placePanel', id: 'x', at: win() })
  })

  it('undoes closeWindow and the container and record edits', () => {
    const doc = sample()
    roundTrip(doc, { kind: 'closeWindow', windowId: 'w1' })
    roundTrip(doc, { kind: 'setSplitRatio', splitId: 'p1', ratios: [1, 1] })
    roundTrip(doc, { kind: 'setNodeRects', canvasId: 'canvas-cv', rects: [{ nodeId: 'n2', rect: R }] })
    roundTrip(doc, { kind: 'updatePanel', id: 'a', patch: { title: 'T', worktreeId: 'wt', fields: { k: 1 } } })
    roundTrip(doc, { kind: 'replacePanel', record: record('a', 'browser') })
  })

  it('undoes relation and worktree ops', () => {
    const doc = sample()
    roundTrip(doc, { kind: 'addRelation', relation: { id: 'r2', from: { kind: 'panel', id: 'b' }, to: { kind: 'panel', id: 'c' } } })
    roundTrip(doc, { kind: 'updateRelation', id: 'r1', patch: { fromSide: null, waypoint: { x: 1, y: 1 } } })
    roundTrip(doc, { kind: 'removeRelation', id: 'r1' })
    roundTrip(doc, { kind: 'setWorktree', worktree: { id: 'wt2', path: '/r/2', color: '#000', status: 'creating' } })
    roundTrip(doc, { kind: 'setWorktree', worktree: { id: 'wt', path: '/r/wt', color: '#000', status: 'removing' } })
    roundTrip(doc, { kind: 'removeWorktree', id: 'wt' })
  })

  it('undoes removing notes, skills and areas with their relations', () => {
    const { doc } = applyOp(sample(), { kind: 'batch', changes: [
      { kind: 'addArea', canvasId: 'canvas-cv', area: { id: 'ar', title: 'A', rect: R } },
      { kind: 'addNote', canvasId: 'canvas-cv', note: { id: 'no', text: 'x', rect: R } },
      { kind: 'addSkill', canvasId: 'canvas-cv', skill: { id: 'sk', names: ['pdf'], rect: R } },
      { kind: 'addRelation', relation: { id: 'r4', from: { kind: 'skill', id: 'sk' }, to: { kind: 'area', id: 'ar', port: 'in' } } },
      { kind: 'addRelation', relation: { id: 'r2', from: { kind: 'note', id: 'no' }, to: { kind: 'area', id: 'ar', port: 'in' } } },
      { kind: 'addRelation', relation: { id: 'r3', from: { kind: 'area', id: 'ar', port: 'in' }, to: { kind: 'panel', id: 'x' } } },
    ] })
    roundTrip(doc, { kind: 'removeNote', canvasId: 'canvas-cv', id: 'no' })
    roundTrip(doc, { kind: 'removeSkill', canvasId: 'canvas-cv', id: 'sk' })
    roundTrip(doc, { kind: 'removeArea', canvasId: 'canvas-cv', id: 'ar' })
    roundTrip(doc, { kind: 'removePanels', ids: ['cv'] })
  })

  it('undoes a batch in reverse order', () => {
    roundTrip(sample(), {
      kind: 'batch',
      changes: [add('e', tab('s2')), { kind: 'placePanel', id: 'e', at: tab('s1') }, { kind: 'removePanels', ids: ['c'] }],
    } as unknown as DocChange)
  })

  it('has nothing to undo for an op that failed', () => {
    expect(invertOp(sample(), { kind: 'removePanels', ids: ['nope'] }, newId)).toEqual([])
  })
})

describe('applicable', () => {
  it('skips the parts of an inverse that are gone by the time it is sent', () => {
    const before = sample()
    const change: DocChange = { kind: 'updatePanel', id: 'c', patch: { title: 'T' } }
    const after = applyOp(before, change).doc
    const inverse = [...invertOp(before, change, newId), { kind: 'removeRelation', id: 'r1' } as DocChange]
    // Someone else removed c and r1 in the meantime.
    const later = applyOp(after, { kind: 'removePanels', ids: ['c', 'a'] }).doc
    expect(applicable(later, inverse)).toEqual([])
    expect(applicable(after, inverse)).toEqual(inverse)
  })

  it('leaves what someone changed after the op, and restores the rest', () => {
    const before = sample()
    const change: DocBatch = {
      kind: 'batch',
      changes: [
        { kind: 'updatePanel', id: 'c', patch: { title: 'T', fields: { k: 1, j: 2 } } },
        { kind: 'setNodeRects', canvasId: 'canvas-cv', rects: [{ nodeId: 'n1', rect: rect(1, 1, 10, 10) }, { nodeId: 'n2', rect: rect(2, 2, 10, 10) }] },
        { kind: 'updateRelation', id: 'r1', patch: { fromSide: 'right' } },
      ],
    }
    const after = applyOp(before, change).doc
    const inverse = invertOp(before, change, newId)
    expect(applyOp(after, { kind: 'batch', changes: applicable(after, inverse, after) }).doc).toEqual(before)

    const later = applyOp(after, {
      kind: 'batch',
      changes: [
        { kind: 'updatePanel', id: 'c', patch: { title: 'B', fields: { k: 9 } } },
        { kind: 'setNodeRects', canvasId: 'canvas-cv', rects: [{ nodeId: 'n2', rect: rect(3, 3, 10, 10) }] },
        { kind: 'updateRelation', id: 'r1', patch: { fromSide: 'bottom' } },
      ],
    }).doc
    const undone = applyOp(later, { kind: 'batch', changes: applicable(later, inverse, after) }).doc
    expect(undone.panels.c.title).toBe('B')
    expect(undone.panels.c.fields).toEqual({ k: 9 })
    expect(undone.canvases['canvas-cv'].nodes.n1.rect).toEqual(R)
    expect(undone.canvases['canvas-cv'].nodes.n2.rect).toEqual(rect(3, 3, 10, 10))
    expect(undone.relations.r1.fromSide).toBe('bottom')
  })

  it('does not put back a replaced record that changed since', () => {
    const before = sample()
    const change: DocChange = { kind: 'replacePanel', record: { ...record('c'), type: 'editor', fields: { path: '/a' } } }
    const after = applyOp(before, change).doc
    const inverse = invertOp(before, change, newId)
    expect(applicable(after, inverse, after)).toEqual(inverse)
    const later = applyOp(after, { kind: 'updatePanel', id: 'c', patch: { title: 'B' } }).doc
    expect(applicable(later, inverse, after)).toEqual([])
  })
})
