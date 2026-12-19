import { afterEach, describe, expect, it, vi } from 'vitest'
import type { Subscription } from '@kernel/rpc/contract'
import { createSequencer, MAIN_WINDOW, type DockNode, type DocumentEvent, type DocOp } from '@workspace/document/contract'
import { add, attachTestWorkspace, buildDocument, type TestWorkspace } from '../../test/clientWorkspace'
import { createClientStateStore } from './clientState'
import { createDocumentStore } from './store'
import { createWindowLayoutStore, placeInLayout, reconcileLayout } from './windowLayout'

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

  it('a panel that joins goes right after the panel before it in the window\'s list', () => {
    const layout = row('h', stack('s1', 'a', 'x'), stack('s2', 'b'))
    expect(reconcileLayout(layout, ['a', 'c', 'x', 'b'], { newId })).toEqual(row('h', stack('s1', 'a', 'c', 'x'), stack('s2', 'b')))
    expect(reconcileLayout(layout, ['a', 'x', 'b', 'c', 'd'], { newId })).toEqual(row('h', stack('s1', 'a', 'x'), stack('s2', 'b', 'c', 'd')))
    expect(reconcileLayout(layout, ['c', 'a', 'x', 'b'], { newId })).toEqual(row('h', stack('s1', 'c', 'a', 'x'), stack('s2', 'b')))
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

  it('a spot that is not in the layout falls back to the window\'s list', () => {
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

  it('a panel that left returns to its stack after the tab it followed, else to its split', () => {
    const was = row('h', stack('s1', 'a'), stack('s2', 'b', 'c', 'd'))
    const left = new Map([['b', was], ['c', was], ['d', was]])
    expect(reconcileLayout(row('h', stack('s1', 'a'), stack('s2', 'b', 'd', 'x')), ['a', 'b', 'c', 'd', 'x'], { left, newId }))
      .toEqual(row('h', stack('s1', 'a'), stack('s2', 'b', 'c', 'd', 'x')))
    // One by one, as ops a restarted runtime lost come back.
    let tree = reconcileLayout(was, ['a'], { newId })
    for (const panels of [['a', 'b'], ['a', 'b', 'c'], ['a', 'b', 'c', 'd']]) tree = reconcileLayout(tree, panels, { left, newId })
    expect(tree).toEqual(was)
  })

  it('a panel whose neighbours all went returns like any other', () => {
    const was = row('h', stack('s1', 'a'), stack('s2', 'b'))
    expect(reconcileLayout(stack('s3', 'x'), ['x', 'b'], { left: new Map([['b', was]]), newId })).toEqual(stack('s3', 'x', 'b'))
  })

  it('leaves and joins in one pass', () => {
    const layout = row('h', stack('s1', 'a'), stack('s2', 'b'))
    expect(reconcileLayout(layout, ['b', 'c'], { newId })).toEqual(stack('s2', 'b', 'c'))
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

  it('a panel the runtime adds opens beside the panel it names, not where the person works', () => {
    ws = attachTestWorkspace('w', doc(), undefined, { layouts: saved })
    ws.state.focus('b')
    ws.remote(add('c', { to: 'window', windowId: MAIN_WINDOW, after: 'a' }))
    expect(ws.layouts.layoutOf(MAIN_WINDOW)).toEqual(row('h', stack('s1', 'a', 'c'), stack('s2', 'b')))
    expect(ws.state.getSnapshot().focusedPanelId).toBe('b')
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

  it('a refused op takes the panel back out of the layout', async () => {
    ws = attachTestWorkspace('w', doc(), undefined, { layouts: saved })
    ws.refuseNext('dirty')
    ws.layouts.place(MAIN_WINDOW, 'w', { to: 'stack', stackId: 's1' })
    ws.document.propose({ kind: 'placePanel', id: 'w', at: { to: 'window', windowId: MAIN_WINDOW } })
    expect(ws.layouts.stackOf('w')).toBe('s1')
    await vi.waitFor(() => expect(ws!.document.pending).toHaveLength(0))
    expect(ws.layouts.getSnapshot()).toEqual(saved)
  })

  it('a refused removal puts the panel back into its split, at its size', async () => {
    const uneven = { [MAIN_WINDOW]: { ...saved[MAIN_WINDOW], ratios: [0.7, 0.3] } as DockNode }
    ws = attachTestWorkspace('w', doc(), undefined, { layouts: uneven })
    ws.refuseNext('dirty')
    ws.document.propose({ kind: 'removePanels', ids: ['b'] })
    expect(ws.layouts.layoutOf(MAIN_WINDOW)).toEqual(stack('s1', 'a'))
    await vi.waitFor(() => expect(ws!.document.pending).toHaveLength(0))
    expect(ws.layouts.getSnapshot()).toEqual(uneven)
  })

  it('undo brings a closed pane back into its split, and one moved out of the window', async () => {
    ws = attachTestWorkspace('w', doc(), undefined, { layouts: saved })
    ws.document.propose({ kind: 'removePanels', ids: ['b'] })
    await vi.waitFor(() => expect(ws!.document.getUndoState().canUndo).toBe(true))
    ws.document.undo()
    expect(ws.layouts.getSnapshot()).toEqual(saved)

    await vi.waitFor(() => expect(ws!.document.pending).toHaveLength(0))
    ws.document.propose({ kind: 'placePanel', id: 'a', at: { to: 'window', windowId: 'w2' } })
    expect(ws.layouts.layoutOf(MAIN_WINDOW)).toEqual(stack('s2', 'b'))
    await vi.waitFor(() => expect(ws!.document.pending).toHaveLength(0))
    ws.document.undo()
    expect(ws.layouts.getSnapshot()).toEqual(saved)
  })

  it('a panel that returns after the layout changed goes beside what is left of its neighbours', () => {
    ws = attachTestWorkspace('w', doc(), undefined, { layouts: saved })
    ws.remote({ kind: 'removePanels', ids: ['b'] })
    ws.remote(add('c', { to: 'window', windowId: MAIN_WINDOW }))
    ws.remote(add('b', { to: 'window', windowId: MAIN_WINDOW }))
    expect(ws.layouts.layoutOf(MAIN_WINDOW)).toMatchObject({ direction: 'horizontal', children: [stack('s1', 'a', 'c'), stack('s2', 'b')] })
  })

  it('a spot of this client wins over where the panel was', () => {
    ws = attachTestWorkspace('w', doc(), undefined, { layouts: saved })
    ws.document.propose({ kind: 'placePanel', id: 'b', at: { to: 'window', windowId: 'w1' } })
    ws.layouts.place(MAIN_WINDOW, 'b', { to: 'stack', stackId: 's1', after: null })
    ws.document.propose({ kind: 'placePanel', id: 'b', at: { to: 'window', windowId: MAIN_WINDOW } })
    expect(ws.layouts.layoutOf(MAIN_WINDOW)).toEqual(stack('s1', 'b', 'a'))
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

describe('a window layout over a reconnect', () => {
  const seed = buildDocument([add('a', { to: 'window', windowId: MAIN_WINDOW })])

  /** A client whose runtime's events the test sends. */
  function client() {
    let runtime = createSequencer({ doc: seed })
    let emit: (event: DocumentEvent) => void = () => {}
    let counter = 0
    const document = createDocumentStore({
      clientId: 'me',
      nextCounter: () => ++counter,
      remote: {
        apply: async ({ op }: { op: DocOp }) => {
          const result = runtime.submit(op)
          if (result.status !== 'applied') throw new Error(result.status)
          emit({ kind: 'op', seq: result.seq, op })
          return result
        },
        subscribe: () => ({
          onEvent(listener: (event: DocumentEvent) => void) { emit = listener; return () => {} },
          done: new Promise<void>(() => {}),
          cancel() {},
        }) as unknown as Subscription<DocumentEvent, void>,
      },
      onReady: () => () => {},
    })
    const layouts = createWindowLayoutStore({ document, newId })
    layouts.arrange(MAIN_WINDOW)
    const sendDocument = () => emit({ kind: 'doc', seq: runtime.seq, epoch: runtime.epoch, startSeq: 0, doc: runtime.doc })
    return {
      document,
      layouts,
      sendDocument,
      /** The runtime restarts from a document.json written before any op. */
      restart() { runtime = createSequencer({ doc: seed }); sendDocument() },
    }
  }

  async function splitInThree() {
    const c = client()
    expect(c.layouts.layoutOf(MAIN_WINDOW)).toBeNull()
    c.sendDocument()
    for (const id of ['b', 'c', 'd']) {
      if (id !== 'd') c.layouts.place(MAIN_WINDOW, id, { to: 'split', beside: c.layouts.stackOf(id === 'b' ? 'a' : 'b')!, side: 'bottom' })
      else c.layouts.place(MAIN_WINDOW, id, { to: 'after', panelId: 'c' })
      c.document.propose(add(id, { to: 'window', windowId: MAIN_WINDOW }))
    }
    await vi.waitFor(() => expect(c.document.pending).toHaveLength(0))
    const split = c.layouts.layoutOf(MAIN_WINDOW)!
    expect(split).toMatchObject({ kind: 'split', children: [{ panels: ['a'] }, { panels: ['b'] }, { panels: ['c', 'd'] }] })
    return { ...c, split }
  }

  it('a full document of the same runtime leaves it alone', async () => {
    const c = await splitInThree()
    c.sendDocument()
    expect(c.layouts.layoutOf(MAIN_WINDOW)).toBe(c.split)
  })

  it('ops a restarted runtime lost come back where they were', async () => {
    const c = await splitInThree()
    c.restart()
    await vi.waitFor(() => expect(c.document.pending).toHaveLength(0))
    expect(Object.keys(c.document.getSnapshot().panels)).toEqual(['a', 'b', 'c', 'd'])
    expect(c.layouts.layoutOf(MAIN_WINDOW)).toEqual(c.split)
  })
})
