import { describe, expect, it } from 'vitest'
import { newNodeRect, rect } from '@workspace/canvas/contract'
import { applyOp, canvasSpace, createDocument, MAIN_WINDOW, type DocChange, type WorkspaceDocument } from '@workspace/document/contract'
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
  it('puts a panel at the recommended spot beside a node', () => {
    const d = doc({ kind: 'addPanel', record: { id: 't', type: 'terminal', title: 't', fields: {} }, at: at(100) })
    const target = placeTargetFor(d, terminal, { near: 't' }, id)
    const [node] = Object.values(d.canvases[C].nodes)
    expect(target).toMatchObject({ to: 'canvas', canvasId: C, rect: newNodeRect(canvasSpace(d.canvases[C]), terminal.defaultSize, { besideId: node.id }) })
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
  it('starts a panel created inside a bound area in its worktree', () => {
    expect(settleNewPanel(doc(), terminal, { at: at(100) }, id).worktreeId).toBe('w1')
  })

  it('keeps a checkout the options name', () => {
    expect(settleNewPanel(doc(), terminal, { at: at(100), worktreeId: 'w2' }, id).worktreeId).toBe('w2')
    expect(settleNewPanel(doc(), terminal, { at: at(100), cwd: '/elsewhere' }, id).worktreeId).toBeUndefined()
  })

  it('adds nothing outside an area, in an unbound one or once the worktree is gone', () => {
    expect(settleNewPanel(doc(), terminal, { at: at(5000) }, id).worktreeId).toBeUndefined()
    const unbound = doc({ kind: 'addArea', canvasId: C, area: { id: 'b', rect: rect(50, 50, 400, 400), title: 'inner' } })
    expect(settleNewPanel(unbound, terminal, { at: at(100) }, id).worktreeId).toBeUndefined()
    const gone = doc({ kind: 'removeWorktree', id: 'w1' })
    expect(settleNewPanel(gone, terminal, { at: at(100) }, id).worktreeId).toBeUndefined()
  })

  it('settles the target where the options name none', () => {
    const settled = settleNewPanel(doc(), terminal, { near: 'cv' }, id)
    expect(settled.at.to).toBe('canvas')
  })
})
