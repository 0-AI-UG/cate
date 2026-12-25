import { describe, expect, it } from 'vitest'
import { newNodeRect, rect, rectContains } from '@workspace/canvas/contract'
import { applyOp, placementSpace, createDocument, MAIN_WINDOW, type DocChange, type WorkspaceDocument } from '@workspace/document/contract'
import { panelDefinition } from '@panels/definitions'
import { placeTargetFor, settleNewPanel } from './placement'

const C = 'canvas-cv'

function doc(...changes: DocChange[]): WorkspaceDocument {
  const result = applyOp(createDocument(), { kind: 'batch', changes: [
    { kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'cv', canvasId: C, fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } },
    { kind: 'setWorktree', worktree: { id: 'w1', path: '/repo/.cate/w1', color: 'blue', status: 'ready' } },
    { kind: 'addArea', canvasId: C, area: { id: 'a', rect: rect(0, 0, 1000, 1000), title: 'API', worktreeId: 'w1' } },
    ...changes,
  ] })
  if (result.error) throw new Error(result.error.message)
  return result.doc
}

let n = 0
const id = () => `id-${++n}`
const terminal = panelDefinition('terminal')!
const at = (x: number) => ({ to: 'canvas' as const, canvasId: C, nodeId: id(), stackId: id(), rect: rect(x, 100, 200, 100) })

describe('placeTargetFor', () => {
  it('puts a panel on the right of the one that opens it, at the recommended spot', () => {
    const d = doc({ kind: 'addPanel', record: { id: 't', type: 'terminal', title: 't', fields: {} }, at: at(100) })
    const target = placeTargetFor(d, terminal, { near: 't' }, id)
    const [node] = Object.values(d.canvases[C].nodes)
    expect(target).toMatchObject({ to: 'canvas', canvasId: C, rect: newNodeRect(placementSpace(d, d.canvases[C]), terminal.defaultSize, { besideId: node.id, side: 'right' }) })
    if (target.to === 'canvas') expect(target.rect.origin.x).toBeGreaterThanOrEqual(node.rect.origin.x + node.rect.size.width)
  })

  it('puts a panel right after one in a window, and one that cannot sit on a canvas after the canvas panel', () => {
    const d = doc(
      { kind: 'addPanel', record: { id: 'docked', type: 'terminal', title: 't', fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } },
      { kind: 'addPanel', record: { id: 't', type: 'terminal', title: 't', fields: {} }, at: at(100) },
    )
    expect(placeTargetFor(d, terminal, { near: 'docked' }, id)).toEqual({ to: 'window', windowId: MAIN_WINDOW, after: 'docked' })
    expect(placeTargetFor(d, panelDefinition('canvas')!, { near: 't' }, id)).toEqual({ to: 'window', windowId: MAIN_WINDOW, after: 'cv' })
    expect(placeTargetFor(d, terminal, {}, id)).toEqual({ to: 'window', windowId: MAIN_WINDOW })
  })
})

describe('settleNewPanel', () => {
  it('makes a full area grow for a panel an agent in it opens, which starts in the worktree of that area', () => {
    const d = doc({ kind: 'addPanel', record: { id: 't', type: 'terminal', title: 't', fields: {} }, at: { to: 'canvas', canvasId: C, nodeId: 'n', stackId: 's', rect: rect(40, 40, 920, 920) } })
    const settled = settleNewPanel(d, terminal, { near: 't' }, id)
    expect(settled.room).toMatchObject([{ kind: 'updateArea', id: 'a' }])
    expect(settled.worktreeId).toBe('w1')
    const { doc: after } = applyOp(d, { kind: 'batch', changes: settled.room })
    if (settled.at.to !== 'canvas') throw new Error('not on the canvas')
    expect(rectContains(after.canvases[C].areas.a.rect, settled.at.rect)).toBe(true)
  })

  it('starts a panel created inside a bound area in its worktree', () => {
    expect(settleNewPanel(doc(), terminal, { at: at(100) }, id).worktreeId).toBe('w1')
  })

  it('keeps a checkout the options name', () => {
    expect(settleNewPanel(doc(), terminal, { at: at(100), worktreeId: 'w2' }, id).worktreeId).toBe('w2')
    expect(settleNewPanel(doc(), terminal, { at: at(100), cwd: '/elsewhere' }, id).worktreeId).toBeUndefined()
  })

  it('starts a tab or split added to a node of a bound area in its worktree', () => {
    const d = doc({ kind: 'addPanel', record: { id: 't', type: 'terminal', title: 't', fields: {} }, at: at(100) })
    const node = Object.values(d.canvases[C].nodes)[0]
    const dock = { kind: 'node' as const, canvasId: C, nodeId: node.id }
    const stackId = node.dock.kind === 'stack' ? node.dock.id : ''
    expect(settleNewPanel(d, terminal, { at: { to: 'stack', dock, stackId } }, id).worktreeId).toBe('w1')
    expect(settleNewPanel(d, terminal, { at: { to: 'split', dock, beside: stackId, side: 'right', stackId: 'x', splitId: 'y' } }, id).worktreeId).toBe('w1')
  })

  it('takes the worktree of the area around an unbound one', () => {
    const unbound = doc({ kind: 'addArea', canvasId: C, area: { id: 'b', rect: rect(50, 50, 400, 400), title: 'inner' } })
    expect(settleNewPanel(unbound, terminal, { at: at(100) }, id).worktreeId).toBe('w1')
  })

  it('adds nothing outside a bound area or once the worktree is gone', () => {
    expect(settleNewPanel(doc(), terminal, { at: at(5000) }, id).worktreeId).toBeUndefined()
    const gone = doc({ kind: 'removeWorktree', id: 'w1' })
    expect(settleNewPanel(gone, terminal, { at: at(100) }, id).worktreeId).toBeUndefined()
  })

  it('settles the target where the options name none', () => {
    const settled = settleNewPanel(doc(), terminal, { near: 'cv' }, id)
    expect(settled.at.to).toBe('canvas')
  })
})
