import { afterEach, describe, expect, it } from 'vitest'
import { MAIN_WINDOW, type DockNode } from '@workspace/document/contract'
import { add, attachTestWorkspace, buildDocument, type TestWorkspace } from '../../test/clientWorkspace'
import { placeInLayout, reconcileLayout } from './windowLayout'

let n = 0
const newId = () => `id${++n}`
const stack = (id: string, ...panels: string[]): DockNode => ({ kind: 'stack', id, panels })
const row = (id: string, ...children: DockNode[]): DockNode =>
  ({ kind: 'split', id, direction: 'horizontal', children, ratios: children.map(() => 1 / children.length) })

describe('reconcileLayout', () => {
  it('starts a device without a layout with one stack in list order', () => {
    expect(reconcileLayout(null, ['a', 'b', 'c'], { newId: () => 's' })).toEqual(stack('s', 'a', 'b', 'c'))
    expect(reconcileLayout(null, [], { newId })).toBeNull()
  })

  it('returns the same layout when it already holds exactly the window', () => {
    const layout = row('h', stack('s1', 'a'), stack('s2', 'b'))
    expect(reconcileLayout(layout, ['b', 'a'], { newId })).toBe(layout)
  })

  it('a panel that joins goes to the end of the active stack, else the first stack', () => {
    const layout = row('h', stack('s1', 'a'), stack('s2', 'b'))
    expect(reconcileLayout(layout, ['a', 'b', 'c'], { active: 's2', newId })).toEqual(row('h', stack('s1', 'a'), stack('s2', 'b', 'c')))
    expect(reconcileLayout(layout, ['a', 'b', 'c'], { active: 'gone', newId })).toEqual(row('h', stack('s1', 'a', 'c'), stack('s2', 'b')))
    expect(reconcileLayout(layout, ['a', 'b', 'c'], { newId })).toEqual(row('h', stack('s1', 'a', 'c'), stack('s2', 'b')))
  })

  it('a panel that joins with a spot of this client lands there', () => {
    const layout = row('h', stack('s1', 'a', 'b'), stack('s2', 'c'))
    const spots = new Map([
      ['d', { to: 'stack' as const, stackId: 's1', after: 'a' }],
      ['e', { to: 'split' as const, beside: 's2', side: 'right' as const }],
      ['f', { to: 'after' as const, panelId: 'c' }],
    ])
    const next = reconcileLayout(layout, ['a', 'b', 'c', 'd', 'e', 'f'], { spots, newId: () => 'new' })
    expect(next).toEqual(row('h', stack('s1', 'a', 'd', 'b'), stack('s2', 'c', 'f'), stack('new', 'e')))
  })

  it('a spot that is not in the layout falls back to the active stack', () => {
    const layout = stack('s1', 'a')
    const spots = new Map([['b', { to: 'stack' as const, stackId: 'gone' }]])
    expect(reconcileLayout(layout, ['a', 'b'], { spots, newId })).toEqual(stack('s1', 'a', 'b'))
  })

  it('a panel that left goes, and emptied stacks and splits collapse', () => {
    const layout = row('h', stack('s1', 'a', 'b'), stack('s2', 'c'))
    expect(reconcileLayout(layout, ['a', 'b'], { newId })).toEqual(stack('s1', 'a', 'b'))
    expect(reconcileLayout(layout, ['c'], { newId })).toEqual(stack('s2', 'c'))
    expect(reconcileLayout(layout, [], { newId })).toBeNull()
  })

  it('leaves and joins in one pass', () => {
    const layout = row('h', stack('s1', 'a'), stack('s2', 'b'))
    expect(reconcileLayout(layout, ['b', 'c'], { active: 's2', newId })).toEqual(stack('s2', 'b', 'c'))
  })
})

describe('placeInLayout', () => {
  const layout = row('h', stack('s1', 'a', 'b'), stack('s2', 'c'))

  it('reorders inside its own stack', () => {
    expect(placeInLayout(layout, 'a', { to: 'stack', stackId: 's1' }, newId)).toEqual(row('h', stack('s1', 'b', 'a'), stack('s2', 'c')))
    expect(placeInLayout(layout, 'b', { to: 'stack', stackId: 's1', after: null }, newId)).toEqual(row('h', stack('s1', 'b', 'a'), stack('s2', 'c')))
    expect(placeInLayout(layout, 'a', { to: 'stack', stackId: 's1', after: 'a' }, newId)).toBe(layout)
  })

  it('moves to another stack, removing the stack it empties', () => {
    expect(placeInLayout(layout, 'c', { to: 'stack', stackId: 's1', after: 'a' }, newId)).toEqual(stack('s1', 'a', 'c', 'b'))
  })

  it('splits beside a stack: left/top before, right/bottom after', () => {
    const left = placeInLayout(layout, 'b', { to: 'split', beside: 's2', side: 'left' }, () => 'n')
    expect(left).toEqual(row('h', stack('s1', 'a'), stack('n', 'b'), stack('s2', 'c')))
    const below = placeInLayout(layout, 'b', { to: 'split', beside: 's2', side: 'bottom' }, () => 'n')
    expect(below).toMatchObject({ children: [stack('s1', 'a'), { kind: 'split', direction: 'vertical', children: [stack('s2', 'c'), stack('n', 'b')] }] })
  })

  it('follows a split that collapsed while the panel moved out', () => {
    // h[s1(a,b), s2(c)]: moving c below h collapses h into s1.
    const next = placeInLayout(layout, 'c', { to: 'split', beside: 'h', side: 'bottom' }, () => 'n')
    expect(next).toMatchObject({ kind: 'split', direction: 'vertical', children: [stack('s1', 'a', 'b'), stack('n', 'c')] })
  })

  it('is null when the spot is not there, or only there because of the panel itself', () => {
    expect(placeInLayout(layout, 'a', { to: 'stack', stackId: 'nope' }, newId)).toBeNull()
    expect(placeInLayout(layout, 'c', { to: 'split', beside: 's2', side: 'left' }, newId)).toBeNull()
    expect(placeInLayout(layout, 'x', { to: 'after', panelId: 'nope' }, newId)).toBeNull()
    expect(placeInLayout(null, 'a', { to: 'stack', stackId: 's1' }, newId)).toBeNull()
  })
})

describe('the window layout store', () => {
  let ws: TestWorkspace | null = null
  afterEach(() => {
    ws?.detach()
    ws = null
  })

  const doc = () => buildDocument([
    add('a', { to: 'window', windowId: MAIN_WINDOW }),
    add('b', { to: 'window', windowId: MAIN_WINDOW }),
    add('w', { to: 'window', windowId: 'w1' }),
  ])
  const saved = { [MAIN_WINDOW]: row('h', stack('s1', 'a'), stack('s2', 'b')) }

  it('keeps only the windows it arranges, from what this device saved', () => {
    ws = attachTestWorkspace('w', doc(), undefined, { layouts: saved })
    expect(ws.layouts.getSnapshot()).toEqual(saved)
    expect(ws.layouts.layoutOf('w1')).toBeNull()
    expect(ws.layouts.stackOf('w')).toBeNull()
    ws.layouts.arrange('w1')
    expect(ws.layouts.layoutOf('w1')).toMatchObject({ kind: 'stack', panels: ['w'] })
  })

  it('a panel another client adds joins the stack of the focused panel', () => {
    ws = attachTestWorkspace('w', doc(), undefined, { layouts: saved })
    ws.state.focus('b')
    ws.remote(add('c', { to: 'window', windowId: MAIN_WINDOW }))
    expect(ws.layouts.stackOf('c')).toBe('s2')
  })

  it('a panel focused on a canvas makes the canvas panel\'s stack active', () => {
    ws = attachTestWorkspace('w', buildDocument([
      add('cv', { to: 'window', windowId: MAIN_WINDOW }, 'canvas', { canvasId: 'C' }),
      add('x', { to: 'canvas', canvasId: 'C', nodeId: 'N', stackId: 'ns', rect: { origin: { x: 0, y: 0 }, size: { width: 10, height: 10 } } }),
      add('b', { to: 'window', windowId: MAIN_WINDOW }),
    ]), undefined, { layouts: { [MAIN_WINDOW]: row('h', stack('s1', 'b'), stack('s2', 'cv')) } })
    ws.state.focus('x')
    ws.remote(add('c', { to: 'window', windowId: MAIN_WINDOW }))
    expect(ws.layouts.stackOf('c')).toBe('s2')
    expect(ws.layouts.stackOf('x')).toBe('ns')
  })

  it('places a panel already in the window at once, never touching the document', () => {
    ws = attachTestWorkspace('w', doc(), undefined, { layouts: saved })
    const before = ws.document.getSnapshot()
    ws.layouts.place(MAIN_WINDOW, 'a', { to: 'stack', stackId: 's2' })
    expect(ws.layouts.layoutOf(MAIN_WINDOW)).toEqual(stack('s2', 'b', 'a'))
    expect(ws.document.getSnapshot()).toBe(before)
    expect(ws.document.pending).toHaveLength(0)
  })

  it('a spot waits for the op that brings its panel in, and is dropped after any other change', () => {
    ws = attachTestWorkspace('w', doc(), undefined, { layouts: saved })
    ws.layouts.place(MAIN_WINDOW, 'w', { to: 'split', beside: 's1', side: 'left' })
    ws.document.propose({ kind: 'placePanel', id: 'w', at: { to: 'window', windowId: MAIN_WINDOW } })
    expect(ws.layouts.layoutOf(MAIN_WINDOW)).toMatchObject({ kind: 'split', children: [{ panels: ['w'] }, stack('s1', 'a'), stack('s2', 'b')] })

    ws.layouts.place(MAIN_WINDOW, 'z', { to: 'stack', stackId: 's1' })
    ws.remote({ kind: 'updatePanel', id: 'a', patch: { title: 'A' } })
    ws.remote(add('z', { to: 'window', windowId: MAIN_WINDOW }))
    expect(ws.layouts.stackOf('z')).toBe(ws.layouts.stackOf('w'))
  })

  it('a refused op takes the panel back out of the layout', () => {
    ws = attachTestWorkspace('w', doc(), undefined, { layouts: saved })
    ws.layouts.place(MAIN_WINDOW, 'nope', { to: 'stack', stackId: 's1' })
    ws.document.propose({ kind: 'placePanel', id: 'nope', at: { to: 'window', windowId: MAIN_WINDOW } })
    expect(ws.layouts.getSnapshot()).toEqual(saved)
  })

  it('a removed window empties its layout', () => {
    ws = attachTestWorkspace('w', doc(), undefined, { arrange: [MAIN_WINDOW, 'w1'] })
    ws.remote({ kind: 'closeWindow', windowId: 'w1' })
    expect(ws.layouts.layoutOf('w1')).toBeNull()
    expect(ws.layouts.getSnapshot()).toHaveProperty('w1', null)
  })

  it('sets split ratios locally, normalised; a wrong count is ignored', () => {
    ws = attachTestWorkspace('w', doc(), undefined, { layouts: saved })
    ws.layouts.setRatios(MAIN_WINDOW, 'h', [3, 1])
    expect(ws.layouts.layoutOf(MAIN_WINDOW)).toMatchObject({ ratios: [0.75, 0.25] })
    ws.layouts.setRatios(MAIN_WINDOW, 'h', [1, 1, 1])
    expect(ws.layouts.layoutOf(MAIN_WINDOW)).toMatchObject({ ratios: [0.75, 0.25] })
    expect(ws.document.pending).toHaveLength(0)
  })
})
