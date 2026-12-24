import { describe, expect, it } from 'vitest'
import { newNodeRect, rect, rectsOverlap } from '@workspace/canvas/contract'
import { applyOp } from './apply'
import { areaHoldings, areaOfPanel, areaWorktree, itemColorKey, moveChanges } from './areas'
import { applicable, invertOp } from './invert'
import type { DocChange, OpErrorCode } from './ops'
import { canvasSpace } from './items'
import { createDocument, MAIN_WINDOW, type CanvasArea, type CanvasItem, type CanvasNote, type CanvasSkill, type WorkspaceDocument } from './schema'
import { validateDocument } from './serialize'

type Doc = WorkspaceDocument
const C = 'canvas-cv'

function ok(doc: Doc, ...changes: DocChange[]): Doc {
  for (const change of changes) {
    const result = applyOp(doc, change)
    if (result.error) throw new Error(`${change.kind}: ${result.error.code} ${result.error.message}`)
    expect(validateDocument(result.doc)).toBeNull()
    doc = result.doc
  }
  return doc
}

function fails(doc: Doc, change: DocChange, code: OpErrorCode): void {
  const result = applyOp(doc, change)
  expect(result.error?.code, JSON.stringify(result.error)).toBe(code)
  expect(result.doc).toBe(doc)
}

const area = (id: string, x: number, y: number, w: number, h: number, extra: Partial<CanvasArea> = {}): CanvasArea =>
  ({ id, rect: rect(x, y, w, h), title: id, ...extra })
const note = (id: string, x: number, y: number, text = id): CanvasNote => ({ id, rect: rect(x, y, 100, 100), text })
const skill = (id: string, x: number, y: number, ...names: string[]): CanvasSkill => ({ id, rect: rect(x, y, 240, 40), names: names.length ? names : ['pdf'] })

/** A canvas panel `cv` in the main window; terminals t1 at (100,100) and t2
 *  at (1100,100) on its canvas. */
function canvasDoc(): Doc {
  return ok(createDocument(),
    { kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'cv', canvasId: C, fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } },
    { kind: 'addPanel', record: { id: 't1', type: 'terminal', title: 't1', fields: {} }, at: { to: 'canvas', canvasId: C, nodeId: 'n1', stackId: 'k1', rect: rect(100, 100, 200, 100) } },
    { kind: 'addPanel', record: { id: 't2', type: 'terminal', title: 't2', fields: {} }, at: { to: 'canvas', canvasId: C, nodeId: 'n2', stackId: 'k2', rect: rect(1100, 100, 200, 100) } },
  )
}

describe('canvas items in the document', () => {
  it('adds, patches and removes areas and notes', () => {
    let doc = ok(canvasDoc(), { kind: 'addArea', canvasId: C, area: area('a', 0, 0, 800, 600, { color: 'blue' }) })
    doc = ok(doc, { kind: 'updateArea', canvasId: C, id: 'a', patch: { title: 'API', color: null, worktreeId: 'w1' } })
    expect(doc.canvases[C].areas.a).toEqual({ id: 'a', rect: rect(0, 0, 800, 600), title: 'API', worktreeId: 'w1' })
    doc = ok(doc, { kind: 'addNote', canvasId: C, note: { ...note('n', 10, 10, 'use pnpm'), author: 'Anna' } })
    doc = ok(doc, { kind: 'updateNote', canvasId: C, id: 'n', patch: { text: 'use pnpm, not npm' } })
    expect(doc.canvases[C].notes.n.text).toBe('use pnpm, not npm')
    doc = ok(doc, { kind: 'removeNote', canvasId: C, id: 'n' }, { kind: 'removeArea', canvasId: C, id: 'a' })
    expect(doc.canvases[C]).toMatchObject({ areas: {}, notes: {} })
  })

  it('adds, patches and removes a skill, as often as it is placed', () => {
    let doc = ok(canvasDoc(), { kind: 'addSkill', canvasId: C, skill: skill('s', 10, 10) }, { kind: 'addSkill', canvasId: C, skill: skill('again', 200, 10) })
    doc = ok(doc, { kind: 'updateSkill', canvasId: C, id: 's', patch: { color: 'blue', rect: rect(5, 5, 100, 100) } })
    // Its size is not the sender's to choose.
    expect(doc.canvases[C].skills.s).toEqual({ id: 's', names: ['pdf'], color: 'blue', rect: rect(5, 5, 240, 40) })
    fails(doc, { kind: 'addSkill', canvasId: C, skill: skill('nameless', 0, 0, '') }, 'rejected')
    fails(doc, { kind: 'updateSkill', canvasId: C, id: 's', patch: { names: [] } }, 'rejected')
    fails(doc, { kind: 'updateSkill', canvasId: C, id: 's', patch: { names: ['pdf', 'pdf'] } }, 'rejected')
    fails(doc, { kind: 'removeSkill', canvasId: C, id: 'nope' }, 'gone')
    expect(Object.keys(ok(doc, { kind: 'removeSkill', canvasId: C, id: 's' }).canvases[C].skills)).toEqual(['again'])
  })

  it('keeps something new clear of the notes and skills, and in or out of an area, never across its edge', () => {
    const doc = ok(canvasDoc(),
      { kind: 'addNote', canvasId: C, note: note('n', 0, 400) },
      { kind: 'addSkill', canvasId: C, skill: skill('s', 400, 400) },
      { kind: 'addArea', canvasId: C, area: area('a', 2000, 0, 800, 600) })
    const space = canvasSpace(doc.canvases[C])
    expect(Object.keys(space.nodes)).toEqual(['n1', 'n2'])
    expect(space.solids).toEqual([rect(0, 400, 100, 100), rect(400, 400, 240, 40)])
    expect(space.regions).toEqual([rect(2000, 0, 800, 600)])
    // The spot beside a node goes elsewhere once a skill lies there.
    const size = { width: 200, height: 100 }
    const spot = newNodeRect(canvasSpace(canvasDoc().canvases[C]), size, { besideId: 'n1' })
    const taken = ok(canvasDoc(), { kind: 'addSkill', canvasId: C, skill: skill('s', spot.origin.x, spot.origin.y) })
    expect(rectsOverlap(newNodeRect(canvasSpace(taken.canvases[C]), size, { besideId: 'n1' }), taken.canvases[C].skills.s.rect)).toBe(false)
  })

  it('brings a removed canvas back with its items on undo', () => {
    const doc = ok(canvasDoc(), { kind: 'addSkill', canvasId: C, skill: skill('s', 10, 10) }, { kind: 'addArea', canvasId: C, area: area('a', 0, 0, 800, 600) }, { kind: 'addNote', canvasId: C, note: note('n', 10, 10) })
    const change: DocChange = { kind: 'removePanels', ids: ['cv'] }
    const removed = ok(doc, change)
    expect(removed.canvases[C]).toBeUndefined()
    let id = 0
    const restored = ok(removed, ...invertOp(doc, change, () => `new-${id++}`))
    expect(restored.canvases[C].areas).toEqual(doc.canvases[C].areas)
    expect(restored.canvases[C].notes).toEqual(doc.canvases[C].notes)
    expect(restored.canvases[C].skills).toEqual(doc.canvases[C].skills)
  })

  it('replaces a canvas panel only while it holds no nodes, areas or notes', () => {
    const empty = ok(createDocument(), { kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'cv', canvasId: C, fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } })
    const withNote = ok(empty, { kind: 'addNote', canvasId: C, note: note('n', 0, 0) })
    const record = { id: 'cv', type: 'terminal' as const, title: 't', fields: {} }
    fails(withNote, { kind: 'replacePanel', record }, 'rejected')
    ok(empty, { kind: 'replacePanel', record })
  })

  it('refuses unknown canvases and ids, reused ids and bad shapes', () => {
    const doc = ok(canvasDoc(), { kind: 'addArea', canvasId: C, area: area('a', 0, 0, 800, 600) })
    fails(doc, { kind: 'addArea', canvasId: 'nope', area: area('b', 0, 0, 10, 10) }, 'gone')
    fails(doc, { kind: 'addArea', canvasId: C, area: area('a', 0, 0, 10, 10) }, 'rejected')
    fails(doc, { kind: 'updateNote', canvasId: C, id: 'x', patch: { text: 'y' } }, 'gone')
    fails(doc, { kind: 'removeArea', canvasId: C, id: 'x' }, 'gone')
    fails(doc, { kind: 'addNote', canvasId: C, note: { ...note('n', 0, 0), text: 'x'.repeat(20_001) } }, 'rejected')
    fails(doc, { kind: 'updateArea', canvasId: C, id: 'a', patch: { worktreeId: '' } }, 'rejected')
    fails(doc, { kind: 'updateNote', canvasId: C, id: 'a', patch: { title: 'x' } as never }, 'rejected')
  })

  it('removes areas and notes with their canvas panel', () => {
    let doc = ok(canvasDoc(), { kind: 'addArea', canvasId: C, area: area('a', 0, 0, 800, 600) }, { kind: 'addNote', canvasId: C, note: note('n', 0, 0) })
    doc = ok(doc, { kind: 'removePanels', ids: ['cv'] })
    expect(doc.canvases[C]).toBeUndefined()
  })

  it('validates areas and notes in a saved document', () => {
    const doc = ok(canvasDoc(), { kind: 'addArea', canvasId: C, area: area('a', 0, 0, 800, 600) })
    const bad = { ...doc, canvases: { [C]: { ...doc.canvases[C], areas: { b: area('a', 0, 0, 1, 1) } } } }
    expect(validateDocument(bad)).toMatch(/wrong key/)
    const extra = { ...doc, canvases: { [C]: { ...doc.canvases[C], stray: {} } } }
    expect(validateDocument(extra)).toMatch(/malformed/)
  })
})

describe('undo of area and note changes', () => {
  let n = 0
  const newId = () => `new-${++n}`
  const roundTrip = (before: Doc, change: DocChange) => {
    const after = applyOp(before, change)
    expect(after.error).toBeUndefined()
    const undone = applyOp(after.doc, { kind: 'batch', changes: invertOp(before, change, newId) })
    expect(undone.error).toBeUndefined()
    expect(undone.doc).toEqual(before)
  }

  it('inverts every change', () => {
    const doc = ok(canvasDoc(), { kind: 'addArea', canvasId: C, area: area('a', 0, 0, 800, 600, { color: 'red' }) }, { kind: 'addNote', canvasId: C, note: note('n', 0, 0) })
    roundTrip(doc, { kind: 'addArea', canvasId: C, area: area('b', 0, 0, 10, 10) })
    roundTrip(doc, { kind: 'updateArea', canvasId: C, id: 'a', patch: { rect: rect(5, 5, 50, 50), color: null, worktreeId: 'w' } })
    roundTrip(doc, { kind: 'removeArea', canvasId: C, id: 'a' })
    roundTrip(doc, { kind: 'addNote', canvasId: C, note: note('m', 0, 0) })
    roundTrip(doc, { kind: 'updateNote', canvasId: C, id: 'n', patch: { text: 'x', color: 'green' } })
    roundTrip(doc, { kind: 'removeNote', canvasId: C, id: 'n' })
    const placed = ok(doc, { kind: 'addSkill', canvasId: C, skill: skill('s', 0, 0) })
    roundTrip(placed, { kind: 'addSkill', canvasId: C, skill: skill('t', 0, 0) })
    roundTrip(placed, { kind: 'updateSkill', canvasId: C, id: 's', patch: { color: 'green', rect: rect(1, 1, 10, 10) } })
    roundTrip(placed, { kind: 'removeSkill', canvasId: C, id: 's' })
  })

  it('leaves a field someone changed since', () => {
    const before = ok(canvasDoc(), { kind: 'addNote', canvasId: C, note: note('n', 0, 0, 'one') })
    const change: DocChange = { kind: 'updateNote', canvasId: C, id: 'n', patch: { text: 'two', rect: rect(9, 9, 100, 100) } }
    const after = ok(before, change)
    const now = ok(after, { kind: 'updateNote', canvasId: C, id: 'n', patch: { text: 'three' } })
    const kept = applicable(now, invertOp(before, change, () => 'x'), after)
    expect(kept).toEqual([{ kind: 'updateNote', canvasId: C, id: 'n', patch: { rect: rect(0, 0, 100, 100) } }])
  })
})

describe('item ids', () => {
  it('refuses the names every object inherits', () => {
    const doc = ok(canvasDoc(), { kind: 'addArea', canvasId: C, area: area('a', 0, 0, 800, 600) })
    for (const id of ['constructor', '__proto__', 'toString']) {
      fails(doc, { kind: 'updateArea', canvasId: C, id, patch: { title: 'x' } }, 'rejected')
      fails(doc, { kind: 'addNote', canvasId: C, note: note(id, 0, 0) }, 'rejected')
    }
  })

  it('are unique across canvases', () => {
    const doc = ok(canvasDoc(),
      { kind: 'addPanel', record: { id: 'cv2', type: 'canvas', title: 'cv2', canvasId: 'other', fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } },
      { kind: 'addNote', canvasId: C, note: note('n', 0, 0) })
    fails(doc, { kind: 'addNote', canvasId: 'other', note: note('n', 0, 0) }, 'rejected')
  })
})

describe('area membership', () => {
  it('puts a panel in the smallest area holding its node center', () => {
    const doc = ok(canvasDoc(),
      { kind: 'addArea', canvasId: C, area: area('outer', 0, 0, 2000, 1000) },
      { kind: 'addArea', canvasId: C, area: area('inner', 50, 50, 400, 300) })
    expect(areaOfPanel(doc, 't1')?.area.id).toBe('inner')
    expect(areaOfPanel(doc, 't2')?.area.id).toBe('outer')
    expect(areaOfPanel(doc, 'cv')).toBeNull()
  })

  it('holds nested areas, their nodes and notes', () => {
    const doc = ok(canvasDoc(),
      { kind: 'addArea', canvasId: C, area: area('outer', 0, 0, 2000, 1000) },
      { kind: 'addArea', canvasId: C, area: area('inner', 50, 50, 400, 300) },
      { kind: 'addArea', canvasId: C, area: area('apart', 3000, 0, 400, 300) },
      { kind: 'addNote', canvasId: C, note: note('n1', 60, 200) },
      { kind: 'addNote', canvasId: C, note: note('n2', 3050, 50) })
    expect(areaHoldings(doc, C, 'outer')).toEqual({ nodes: ['n1', 'n2'], panels: ['t1', 't2'], items: [{ kind: 'area', item: doc.canvases[C].areas.inner }, { kind: 'note', item: doc.canvases[C].notes.n1 }] })
    expect(areaHoldings(doc, C, 'inner').panels).toEqual(['t1'])
    expect(areaHoldings(doc, C, 'apart')).toEqual({ nodes: [], panels: [], items: [{ kind: 'note', item: doc.canvases[C].notes.n2 }] })
  })

  it('binds an area only while its worktree exists', () => {
    const doc = ok(canvasDoc(),
      { kind: 'setWorktree', worktree: { id: 'w1', path: '/repo/.cate/w1', color: 'blue', status: 'ready' } },
      { kind: 'addArea', canvasId: C, area: area('a', 0, 0, 10, 10, { worktreeId: 'w1' }) })
    expect(areaWorktree(doc, doc.canvases[C].areas.a)).toBe('w1')
    const gone = ok(doc, { kind: 'removeWorktree', id: 'w1' })
    expect(areaWorktree(gone, gone.canvases[C].areas.a)).toBeUndefined()
  })
})

describe('moving an area', () => {
  it('moves what is selected with it once, though the area holds it too', () => {
    const doc = ok(canvasDoc(),
      { kind: 'addArea', canvasId: C, area: area('a', 0, 0, 2000, 1000) },
      { kind: 'addNote', canvasId: C, note: note('n', 1500, 500) },
      { kind: 'addNote', canvasId: C, note: note('far', 5000, 500) })
    const things = { nodes: ['n1', 'gone'], items: [{ kind: 'area', id: 'a' }, { kind: 'note', id: 'n' }, { kind: 'note', id: 'far' }, { kind: 'note', id: 'gone' }] as const }
    const changes = moveChanges(doc, C, [{ things, by: { x: 10, y: 0 } }])
    expect(changes).toHaveLength(4)
    const { nodes, areas, notes } = ok(doc, ...changes).canvases[C]
    expect([nodes.n1, areas.a, notes.n, notes.far].map((thing) => thing.rect.origin.x)).toEqual([110, 10, 1510, 5010])
  })

  it('undoes for what is left when a held panel was closed since', () => {
    const before = ok(canvasDoc(), { kind: 'addArea', canvasId: C, area: area('a', 0, 0, 2000, 1000) })
    const move = { kind: 'batch' as const, changes: moveChanges(before, C, [{ things: { nodes: [], items: [{ kind: 'area', id: 'a' }] }, by: { x: 1000, y: 0 } }]) }
    const after = ok(before, ...move.changes)
    const now = ok(after, { kind: 'removePanels', ids: ['t2'] })
    const undone = ok(now, ...applicable(now, invertOp(before, move, () => 'x'), after))
    expect(undone.canvases[C].areas.a.rect).toEqual(before.canvases[C].areas.a.rect)
    expect(undone.canvases[C].nodes).toEqual({ n1: before.canvases[C].nodes.n1 })
  })

  it('undoes onto a node an earlier part of the undo brings back', () => {
    const before = ok(canvasDoc(), { kind: 'addArea', canvasId: C, area: area('a', 0, 0, 2000, 1000) })
    const op = { kind: 'batch' as const, changes: [...moveChanges(before, C, [{ things: { nodes: [], items: [{ kind: 'area', id: 'a' }] }, by: { x: 1000, y: 0 } }]), { kind: 'removePanels' as const, ids: ['t2'] }] }
    const after = ok(before, ...op.changes)
    expect(ok(after, ...applicable(after, invertOp(before, op, () => 'x'), after))).toEqual(before)
  })

  it('moves it with nested areas, unpinned nodes and items, as one batch', () => {
    const doc = ok(canvasDoc(),
      { kind: 'addArea', canvasId: C, area: area('outer', 0, 0, 2000, 1000) },
      { kind: 'addArea', canvasId: C, area: area('inner', 50, 50, 400, 300) },
      { kind: 'addNote', canvasId: C, note: note('n', 1500, 500) },
      { kind: 'addNote', canvasId: C, note: note('far', 5000, 500) },
      { kind: 'addSkill', canvasId: C, skill: skill('s', 1000, 600) })
    const changes = moveChanges(doc, C, [{ things: { nodes: [], items: [{ kind: 'area', id: 'outer' }] }, by: { x: 10, y: 20 } }], (nodeId) => nodeId !== 'n2')
    const moved = ok(doc, ...changes)
    expect(moved.canvases[C].areas.outer.rect).toEqual(rect(10, 20, 2000, 1000))
    expect(moved.canvases[C].areas.inner.rect).toEqual(rect(60, 70, 400, 300))
    expect(moved.canvases[C].nodes.n1.rect).toEqual(rect(110, 120, 200, 100))
    expect(moved.canvases[C].nodes.n2.rect).toEqual(doc.canvases[C].nodes.n2.rect)
    expect(moved.canvases[C].notes.n.rect).toEqual(rect(1510, 520, 100, 100))
    expect(moved.canvases[C].skills.s.rect).toEqual(rect(1010, 620, 240, 40))
    expect(moved.canvases[C].notes.far.rect).toEqual(doc.canvases[C].notes.far.rect)
    expect(moveChanges(doc, C, [{ things: { nodes: [], items: [{ kind: 'area', id: 'outer' }] }, by: { x: 0, y: 0 } }])).toEqual([])
  })
})

it('every kind of item draws in its own color, but a bound area in its worktree\'s', () => {
  const rect = { origin: { x: 0, y: 0 }, size: { width: 10, height: 10 } }
  const worktrees = { w: { id: 'w', path: '/w', color: 'green' } } as unknown as WorkspaceDocument['worktrees']
  const colorOf = (item: CanvasItem) => itemColorKey({ worktrees }, item)
  expect(colorOf({ kind: 'note', item: { id: 'n', rect, text: '', color: 'red' } })).toBe('red')
  expect(colorOf({ kind: 'skill', item: { id: 's', rect, names: ['pdf'], color: 'red' } })).toBe('red')
  expect(colorOf({ kind: 'area', item: { id: 'a', rect, title: '', color: 'red' } })).toBe('red')
  expect(colorOf({ kind: 'area', item: { id: 'a', rect, title: '', color: 'red', worktreeId: 'w' } })).toBe('green')
  expect(colorOf({ kind: 'note', item: { id: 'n', rect, text: '' } })).toBeUndefined()
})
