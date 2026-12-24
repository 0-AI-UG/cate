import { rectHolds, rectsOverlap } from '@workspace/canvas/contract'
import { areaHoldings, placementSpace } from '@workspace/document/contract'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { rect } from '@workspace/canvas/contract'
import { createClientStateStore } from '@client/document'
import { createCanvasView } from './store'
import { focusedNodeId } from './selection'
import { canvasDocument, fakeDocument } from './testing.canvas'

const nodes = [
  { nodeId: 'a', panelId: 'pa', rect: rect(0, 0, 400, 300) },
  { nodeId: 'b', panelId: 'pb', rect: rect(500, 0, 400, 300) },
  { nodeId: 'c', panelId: 'pc', rect: rect(0, 400, 400, 300) },
]

function setup(options: { animate?: boolean } = {}) {
  const document = fakeDocument(canvasDocument(nodes))
  const clientState = createClientStateStore()
  let n = 0
  const store = createCanvasView({ workspaceId: 'ws', canvasId: 'c1', document, clientState, animate: options.animate ?? false, newId: () => `id-${++n}` })
  store.getState().setContainerSize({ width: 1000, height: 800 })
  return { store, document, clientState }
}

afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

/** Animation frames that run only when flushed, so a glide can overlap
 *  whatever the test does next. */
function manualFrames() {
  let queue = new Map<number, FrameRequestCallback>()
  let next = 0
  let now = 0
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => {
    queue.set(++next, callback)
    return next
  })
  vi.stubGlobal('cancelAnimationFrame', (id: number) => { queue.delete(id) })
  return {
    flush(max = 1000) {
      for (let i = 0; i < max && queue.size > 0; i++) {
        const due = queue
        queue = new Map()
        now += 16
        for (const callback of due.values()) callback(now)
      }
    },
  }
}

const camera = (store: ReturnType<typeof setup>['store']) => ({ zoom: store.getState().zoomLevel, offset: store.getState().viewportOffset })
/** Where a camera move lands, to float precision (shots round-trip the offset). */
function expectCamera(store: ReturnType<typeof setup>['store'], expected: { zoom: number; offset: { x: number; y: number } }) {
  const { zoom, offset } = camera(store)
  expect(zoom).toBeCloseTo(expected.zoom, 6)
  expect(offset.x).toBeCloseTo(expected.offset.x, 6)
  expect(offset.y).toBeCloseTo(expected.offset.y, 6)
}
const settledCamera = (store: ReturnType<typeof setup>['store']) => {
  const { center, zoom } = store.getState().cameraHeading()
  const { width, height } = store.getState().containerSize
  return { zoom, offset: { x: width / 2 - center.x * zoom, y: height / 2 - center.y * zoom } }
}

describe('canvas view store', () => {
  it('zooms to fit areas and notes along with the nodes', () => {
    const { store, document } = setup()
    store.getState().zoomToFit()
    const nodesOnly = store.getState().zoomLevel
    document.propose({ kind: 'addNote', canvasId: 'c1', note: { id: 'far', rect: rect(6000, 4000, 200, 100), text: '' } })
    store.getState().zoomToFit()
    expect(store.getState().zoomLevel).toBeLessThan(nodesOnly)
  })

  it('derives nodes from the document in creation order', () => {
    const { store } = setup()
    const s = store.getState()
    expect(Object.keys(s.nodes)).toEqual(['a', 'b', 'c'])
    expect(s.nodes.b.origin).toEqual({ x: 500, y: 0 })
    expect(s.nodes.b.rect.origin).toBe(s.nodes.b.origin)
    expect(s.sortedNodesByCreationOrder().map((node) => node.creationIndex)).toEqual([0, 1, 2])
  })

  it('keeps node identity across pan and zoom', () => {
    const { store } = setup()
    const before = store.getState().nodes
    store.getState().setViewportOffset({ x: 10, y: 20 })
    store.getState().setZoom(2)
    expect(store.getState().nodes).toBe(before)
  })

  it('previews a move locally and sends one op on commit', () => {
    const { store, document } = setup()
    store.getState().moveNode('a', { x: 10, y: 10 })
    store.getState().moveNode('a', { x: 20, y: 30 })
    expect(store.getState().nodes.a.origin).toEqual({ x: 20, y: 30 })
    expect(document.proposed).toHaveLength(0)
    store.getState().commitPreview()
    expect(document.proposed).toEqual([{ kind: 'setNodeRects', canvasId: 'c1', rects: [{ nodeId: 'a', rect: rect(20, 30, 400, 300) }] }])
    expect(store.getState().preview).toEqual({})
    expect(document.getSnapshot().canvases.c1.nodes.a.rect.origin).toEqual({ x: 20, y: 30 })
  })

  it('sends nothing when a gesture ends where it started', () => {
    const { store, document } = setup()
    store.getState().moveNode('a', { x: 0, y: 0 })
    store.getState().commitPreview()
    expect(document.proposed).toHaveLength(0)
  })

  it('arranges with one op each', () => {
    const { store, document } = setup()
    store.getState().autoLayout()
    expect(document.proposed).toHaveLength(1)
    expect(document.proposed[0]).toMatchObject({ kind: 'setNodeRects', canvasId: 'c1' })
    store.getState().selectNodes(['a', 'b'])
    store.getState().stackSelected('column')
    expect(document.proposed).toHaveLength(2)
    store.getState().tidyGridSelected()
    expect(document.proposed).toHaveLength(3)
  })

  it('arranges around locked nodes, never moving them', () => {
    const { store, document } = setup()
    store.getState().toggleLock('a')
    store.getState().selectNodes(['a', 'b', 'c'])
    store.getState().tidyGridSelected()
    store.getState().autoLayout()
    const moved = document.proposed.flatMap((change) => (change.kind === 'setNodeRects' ? change.rects.map((r) => r.nodeId) : []))
    expect(moved).not.toContain('a')
    expect(moved.length).toBeGreaterThan(0)
  })

  it('focus activates, raises and focuses the node panel in client state', () => {
    const { store, clientState } = setup()
    const zBefore = store.getState().nodes.a.zOrder
    store.getState().focusNode('a')
    const s = store.getState()
    expect(focusedNodeId(s)).toBe('a')
    expect(s.nodes.a.zOrder).toBeGreaterThan(zBefore)
    expect(s.nodes.a.zOrder).toBeGreaterThan(s.nodes.c.zOrder)
    expect(clientState.getSnapshot().focusedPanelId).toBe('pa')
    expect(clientState.getSnapshot().selection.c1).toEqual({ nodes: ['a'], items: [], active: 'a' })
  })

  it('pure selection never activates', () => {
    const { store } = setup()
    store.getState().focusNode('a')
    store.getState().selectNodes(['b', 'c'], true)
    expect(store.getState().selection).toEqual(['a', 'b', 'c'])
    expect(focusedNodeId(store.getState())).toBeNull()
  })

  it('returns focus to the canvas panel when the selection loses its active node', () => {
    const { store, clientState } = setup()
    store.getState().focusNode('a')
    expect(clientState.getSnapshot().focusedPanelId).toBe('pa')
    store.getState().selectNodes(['b'], true)
    expect(clientState.getSnapshot().selection.c1).toEqual({ nodes: ['a', 'b'], items: [], active: null })
    expect(clientState.getSnapshot().focusedPanelId).toBe('canvas-panel')
  })

  it('reads its selection from client state, the one place it lives', () => {
    const { store, clientState, document } = setup()
    clientState.setSelection('c1', { nodes: ['b'], items: [], active: 'b' })
    expect(store.getState().selection).toEqual(['b'])
    expect(focusedNodeId(store.getState())).toBe('b')
    store.getState().unfocus()
    expect(clientState.getSnapshot().selection.c1).toEqual({ nodes: ['b'], items: [], active: null })
    // A view made later starts from it too.
    const later = createCanvasView({ workspaceId: 'ws', canvasId: 'c1', document, clientState, animate: false })
    expect(later.getState().selection).toEqual(['b'])
    expect(later.getState().selectionActive).toBe(false)
    later.getState().dispose()
  })

  it('leaves focus held outside the canvas alone', () => {
    const { store, clientState } = setup()
    store.getState().focusNode('a')
    clientState.focus('elsewhere')
    store.getState().unfocus()
    expect(clientState.getSnapshot().focusedPanelId).toBe('elsewhere')
  })

  describe('with canvas items', () => {
    const note = (id: string, x: number, y: number) => ({ kind: 'addNote' as const, canvasId: 'c1', note: { id, rect: rect(x, y, 200, 100), text: '' } })
    const area = (id: string, x: number, y: number, w: number, h: number) => ({ kind: 'addArea' as const, canvasId: 'c1', area: { id, rect: rect(x, y, w, h), title: '' } })

    it('selects all of both kinds, and a focused panel lets go of the items', () => {
      const { store, document, clientState } = setup()
      document.propose(note('n', 1000, 0))
      document.propose(area('r', 3000, 0, 400, 300))
      store.getState().selectAll()
      expect([...store.getState().selection].sort()).toEqual(['a', 'b', 'c'])
      expect(store.getState().selectedItems).toEqual([{ kind: 'area', id: 'r' }, { kind: 'note', id: 'n' }])
      expect(clientState.getSnapshot().selection.c1.items).toHaveLength(2)
      store.getState().focusNode('a')
      expect(store.getState().selectedItems).toEqual([])
    })

    it('drops a removed item from the selection and keeps the rest', () => {
      const { store, document } = setup()
      document.propose(note('n', 1000, 0))
      store.getState().selectAll()
      document.propose({ kind: 'removeNote', canvasId: 'c1', id: 'n' })
      expect(store.getState().selectedItems).toEqual([])
      expect(store.getState().selection).toHaveLength(3)
    })

    it('Zoom to Selection frames both', () => {
      const { store, document } = setup()
      document.propose(note('n', 1000, 1000))
      store.getState().select({ nodes: ['a'], items: [{ kind: 'note', id: 'n' }] })
      store.getState().zoomToSelection()
      expect(store.getState().cameraHeading().center).toEqual({ x: 600, y: 550 })
      store.getState().stopCamera()
    })

    it('Auto Layout leaves the panels of an area in it, and covers no item with the others', () => {
      const { store, document } = setup()
      const [a] = store.getState().sortedNodesByCreationOrder()
      const held = a.rect
      document.propose(area('r', held.origin.x - 20, held.origin.y - 60, held.size.width + 40, held.size.height + 80))
      document.propose(note('n', 900, 20))
      const inArea = () => areaHoldings(document.getSnapshot(), 'c1', 'r').nodes
      const before = inArea()
      expect(before).toContain(a.id)
      store.getState().autoLayout()
      const { nodes, areas, notes } = document.getSnapshot().canvases.c1
      expect(nodes[a.id].rect).toEqual(held)
      expect(inArea()).toEqual(before)
      const moved = Object.values(nodes).filter((node) => !before.includes(node.id))
      expect(moved.length).toBeGreaterThan(0)
      for (const node of moved) for (const item of [areas.r, notes.n]) expect(rectsOverlap(node.rect, item.rect)).toBe(false)
      store.getState().stopCamera()
    })

    it('tidies both in one op, what a selected area holds going with it', () => {
      const { store, document } = setup()
      document.propose(area('r', 2000, 2000, 600, 400))
      document.propose(note('in', 2100, 2100))
      document.propose(note('n', 1000, 1000))
      store.getState().select({ nodes: ['a'], items: [{ kind: 'area', id: 'r' }, { kind: 'note', id: 'in' }, { kind: 'note', id: 'n' }] })
      const before = document.proposed.length
      store.getState().tidyGridSelected()
      expect(document.proposed).toHaveLength(before + 1)
      const { nodes, areas, notes } = document.getSnapshot().canvases.c1
      expect([nodes.a, notes.n, areas.r].map((thing) => thing.rect.origin)).toEqual([{ x: 0, y: 0 }, { x: 616, y: 0 }, { x: 0, y: 416 }])
      expect(notes.in.rect.origin).toEqual({ x: 100, y: 516 })
    })
  })

  it('drops a removed node from the selection', () => {
    const { store, document } = setup()
    store.getState().focusNode('b')
    document.propose({ kind: 'removePanels', ids: ['pb'] })
    expect(store.getState().nodes.b).toBeUndefined()
    expect(store.getState().selection).toEqual([])
    expect(store.getState().selectionActive).toBe(false)
  })

  it('plays an exit for a closed node, then drops it', () => {
    vi.useFakeTimers()
    const { store, document } = setup({ animate: true })
    document.propose({ kind: 'removePanels', ids: ['pb'] })
    expect(store.getState().nodes.b.animationState).toBe('exiting')
    expect(store.getState().nodeForPanel('pb')).toBeNull()
    vi.advanceTimersByTime(250)
    expect(store.getState().nodes.b).toBeUndefined()
  })

  it('new nodes enter after the first sync', () => {
    const { store, document } = setup({ animate: true })
    expect(store.getState().nodes.a.animationState).toBe('idle')
    document.propose({
      kind: 'addPanel',
      record: { id: 'pd', type: 'terminal', title: 'd', fields: {} },
      at: { to: 'canvas', canvasId: 'c1', nodeId: 'd', stackId: 'sd', rect: rect(900, 900, 100, 100) },
    })
    expect(store.getState().nodes.d.animationState).toBe('entering')
  })

  it('places a panel on a free spot with one placePanel op', () => {
    const { store, document } = setup()
    document.propose({
      kind: 'addPanel',
      record: { id: 'loose', type: 'terminal', title: 'loose', fields: {} },
      at: { to: 'window', windowId: 'main' },
    })
    const nodeId = store.getState().placePanel('loose', { size: { width: 400, height: 300 } })
    expect(nodeId).not.toBeNull()
    const placed = document.proposed.at(-1)
    expect(placed).toMatchObject({ kind: 'placePanel', id: 'loose', at: { to: 'canvas', canvasId: 'c1' } })
    const node = store.getState().nodes[nodeId!]
    for (const other of ['a', 'b', 'c']) {
      const o = store.getState().nodes[other].rect
      const overlap = !(node.origin.x + 400 <= o.origin.x || o.origin.x + o.size.width <= node.origin.x
        || node.origin.y + 300 <= o.origin.y || o.origin.y + o.size.height <= node.origin.y)
      expect(overlap).toBe(false)
    }
    expect(focusedNodeId(store.getState())).toBe(nodeId)
  })

  it('locks and z-order are client state', () => {
    const { store, document } = setup()
    store.getState().toggleLock('a')
    store.getState().moveToBack('b')
    expect(store.getState().nodes.a.isLocked).toBe(true)
    expect(store.getState().nodes.b.zOrder).toBeLessThan(store.getState().nodes.a.zOrder)
    expect(document.proposed).toHaveLength(0)
  })

  it('a peek centres and emphasises a node, and goes back to where the first peek began', () => {
    const { store } = setup()
    store.getState().setViewportOffset({ x: 7, y: 9 })
    store.getState().peek('a')
    expect(store.getState().viewportOffset).toEqual({ x: 300, y: 250 })
    expect(store.getState().emphasis.peek).toEqual({ kind: 'peek', ids: ['a'] })
    store.getState().peek('b')
    expect(store.getState().viewportOffset).toEqual({ x: -200, y: 250 })
    store.getState().peek(null)
    expect(store.getState().viewportOffset).toEqual({ x: 7, y: 9 })
    expect(store.getState().emphasis.peek).toBeUndefined()
  })

  it('focusing the peeked node keeps the view where the peek went', () => {
    const { store } = setup()
    store.getState().peek('a')
    store.getState().focusAndCenter('a')
    store.getState().peek(null)
    expect(store.getState().viewportOffset).toEqual({ x: 300, y: 250 })
    expect(focusedNodeId(store.getState())).toBe('a')
  })

  it('navigates to the nearest node in a direction', () => {
    const { store } = setup()
    store.getState().focusNode('a')
    store.getState().navigateDirection('right')
    expect(focusedNodeId(store.getState())).toBe('b')
    store.getState().navigateSelect('left')
    expect(store.getState().selection).toEqual(['a'])
    expect(store.getState().selectionActive).toBe(false)
  })

  it('offers placement candidates and places through the caller', () => {
    const { store } = setup()
    const place = vi.fn(() => 'new-node')
    const onCancelled = vi.fn()
    const zoom = store.getState().zoomLevel
    expect(store.getState().beginPlacement({ subject: { kind: 'panel', type: 'terminal' }, availability: 'new', existing: [], size: { width: 400, height: 300 }, place, onCancelled })).toBe(true)
    const pending = store.getState().pendingPlacement!
    expect(pending.candidates.length).toBeGreaterThan(0)
    expect(store.getState().pickPlacementSpot(0)).toBe('new-node')
    expect(place).toHaveBeenCalledWith(pending.candidates[0].point, pending.candidates[0].size)
    expect(store.getState().pendingPlacement).toBeNull()
    expect(store.getState().zoomLevel).toBe(zoom)
    expect(onCancelled).not.toHaveBeenCalled()
  })

  it('places a panel beside the one it was opened from, off the lines between panels', () => {
    const { store, document } = setup()
    store.getState().focusNode('b')
    const spot = () => {
      store.getState().beginPlacement({ subject: { kind: 'panel', type: 'terminal' }, from: { kind: 'panel', id: 'pa' }, availability: 'new', existing: [], size: { width: 400, height: 300 }, onCancelled: () => {} })
      const { point, size } = store.getState().pendingPlacement!.candidates[0]
      store.getState().cancelPlacement()
      return { origin: point, size }
    }
    const first = spot()
    const a = store.getState().nodes.a.rect
    expect(rectsOverlap(first, { origin: { x: a.origin.x - 41, y: a.origin.y - 41 }, size: { width: a.size.width + 82, height: a.size.height + 82 } })).toBe(true)
    document.propose({ kind: 'addRelation', relation: { id: 'r', from: { kind: 'panel', id: 'pa' }, to: { kind: 'panel', id: 'pb' } } })
    const doc = document.getSnapshot()
    const lines = placementSpace(doc, doc.canvases.c1).lines!
    expect(lines.length).toBeGreaterThan(0)
    expect(lines.some((p) => rectHolds(spot(), p))).toBe(false)
  })

  it('cancelling a target restores the camera', () => {
    const { store } = setup()
    store.getState().setZoomAndOffset(1.7, { x: 33, y: 44 })
    const onCancelled = vi.fn()
    store.getState().beginPlacement({ subject: { kind: 'panel', type: 'terminal' }, availability: 'both', existing: [{ panelId: 'pb', title: 'b' }], size: { width: 400, height: 300 }, onCancelled })
    store.getState().cancelPlacement()
    expect(onCancelled).toHaveBeenCalledOnce()
    expectCamera(store, { zoom: 1.7, offset: { x: 33, y: 44 } })
  })

  describe('a panel target request, end to end', () => {
    // Every way a request starts and ends. The panel that asked is revealed
    // around it (a centring glide), before the request opens or while it is
    // open, as client/host does it. While open, the request's framing holds and
    // shows every choice; once ended, the camera is where it was heading
    // before, or, for a new spot, centred on that spot at that zoom.
    type Ending = 'new' | 'existing' | 'cancel'
    const cases: { name: string; availability: 'new' | 'existing' | 'both'; creatorPlaces?: boolean; ending: Ending }[] = [
      { name: 'creation, placed by the creator', availability: 'new', creatorPlaces: true, ending: 'new' },
      { name: 'creation, made by the caller', availability: 'new', ending: 'new' },
      { name: 'creation, cancelled', availability: 'new', ending: 'cancel' },
      { name: 'selection', availability: 'existing', ending: 'existing' },
      { name: 'selection, cancelled', availability: 'existing', ending: 'cancel' },
      { name: 'selection and creation, picking a new spot', availability: 'both', ending: 'new' },
      { name: 'selection and creation, picking a new spot the creator places', availability: 'both', creatorPlaces: true, ending: 'new' },
      { name: 'selection and creation, picking an existing panel', availability: 'both', ending: 'existing' },
      { name: 'selection and creation, cancelled', availability: 'both', ending: 'cancel' },
    ]
    const container = { width: 1000, height: 800 }
    const zoom = 2
    /** The offset that centres node a at `zoom`: where the reveal glides. */
    const revealed = { x: container.width / 2 - 200 * zoom, y: container.height / 2 - 150 * zoom }

    for (const reveal of ['before', 'while open'] as const) {
      for (const flow of cases) {
        it(`${flow.name}, source revealed ${reveal}`, () => {
          const frames = manualFrames()
          const { store } = setup()
          store.getState().setZoomAndOffset(zoom, { x: 0, y: 0 })
          if (reveal === 'before') store.getState().focusAndCenter('a')
          const before = { zoom, offset: reveal === 'before' ? revealed : { x: 0, y: 0 } }

          const place = vi.fn(() => 'new-node')
          const onSelected = vi.fn()
          const onCancelled = vi.fn()
          expect(store.getState().beginPlacement({
            subject: { kind: 'panel', type: 'review' },
            availability: flow.availability,
            existing: flow.availability === 'new' ? [] : [{ panelId: 'pb', title: 'b' }],
            size: { width: 400, height: 300 },
            ...(flow.creatorPlaces ? { place } : {}),
            onSelected,
            onCancelled,
          })).toBe(true)
          const fitted = settledCamera(store)
          if (reveal === 'while open') store.getState().focusAndCenter('a')
          frames.flush()

          // Open: the framing holds and every choice is on screen.
          const pending = store.getState().pendingPlacement!
          expectCamera(store, fitted)
          const choices = [
            ...pending.candidates.map((c) => ({ origin: c.point, size: c.size })),
            ...pending.existing.map((c) => store.getState().nodes[c.nodeId].rect),
          ]
          expect(choices.length).toBeGreaterThan(0)
          for (const choice of choices) {
            const tl = store.getState().canvasToView(choice.origin)
            const br = store.getState().canvasToView({ x: choice.origin.x + choice.size.width, y: choice.origin.y + choice.size.height })
            expect(tl.x).toBeGreaterThanOrEqual(0)
            expect(tl.y).toBeGreaterThanOrEqual(0)
            expect(br.x).toBeLessThanOrEqual(container.width)
            expect(br.y).toBeLessThanOrEqual(container.height)
          }

          // Ended: the camera lands where intended and stays there.
          const spot = pending.candidates[0]
          if (flow.ending === 'new') store.getState().pickPlacementSpot(0)
          else if (flow.ending === 'existing') store.getState().pickExistingPanel('pb')
          else store.getState().cancelPlacement()
          frames.flush()

          expect(store.getState().pendingPlacement).toBeNull()
          if (flow.ending === 'new') {
            if (flow.creatorPlaces) expect(place).toHaveBeenCalledWith(spot.point, spot.size)
            expect(store.getState().zoomLevel).toBeCloseTo(zoom, 6)
            const centre = store.getState().canvasToView({ x: spot.point.x + spot.size.width / 2, y: spot.point.y + spot.size.height / 2 })
            expect(centre.x).toBeCloseTo(container.width / 2, 6)
            expect(centre.y).toBeCloseTo(container.height / 2, 6)
          } else {
            expectCamera(store, before)
          }
          if (flow.ending === 'new' && !flow.creatorPlaces) expect(onSelected).toHaveBeenCalledWith({ kind: 'new', point: spot.point, size: spot.size })
          if (flow.ending === 'existing') expect(onSelected).toHaveBeenCalledWith({ kind: 'existing', panelId: 'pb' })
          expect(onCancelled).toHaveBeenCalledTimes(flow.ending === 'cancel' ? 1 : 0)
        })
      }
    }
  })

  describe('the camera', () => {
    it('zooms back in to a new node from where the target request zoomed out, in one move', () => {
      const frames = manualFrames()
      const { store } = setup()
      store.getState().setZoomAndOffset(2, { x: 0, y: 0 })
      // The creator focuses and centres the node it places, as placeOnCanvas does.
      const place = vi.fn(() => { store.getState().focusAndCenter('a'); return 'a' })
      store.getState().beginPlacement({ subject: { kind: 'panel', type: 'terminal' }, availability: 'new', existing: [], size: { width: 400, height: 300 }, place, onCancelled: () => {} })
      frames.flush()
      const out = store.getState().zoomLevel
      expect(out).toBeLessThan(2)

      const zooms: number[] = []
      const stop = store.subscribe((state) => { zooms.push(state.zoomLevel) })
      store.getState().pickPlacementSpot(0)
      frames.flush()
      stop()

      // No jump back to the zoom before the request: the zoom only rises,
      // from the zoomed-out framing, a little each frame.
      expect(zooms.length).toBeGreaterThan(5)
      expect(zooms[0]).toBeLessThan(out + (2 - out) / 2)
      for (let i = 1; i < zooms.length; i++) expect(zooms[i]).toBeGreaterThanOrEqual(zooms[i - 1])
      expect(store.getState().zoomLevel).toBeCloseTo(2, 6)
      const centre = store.getState().canvasToView({ x: 200, y: 150 })
      expect(centre.x).toBeCloseTo(500, 6)
      expect(centre.y).toBeCloseTo(400, 6)
    })

    it('a move bends towards a new target instead of restarting', () => {
      const frames = manualFrames()
      const { store } = setup()
      store.getState().focusAndCenter('b')
      frames.flush(3)
      const midway = store.getState().viewportOffset
      store.getState().focusAndCenter('c')
      frames.flush(1)
      // Still heading right from where it was, not snapped anywhere.
      expect(Math.abs(store.getState().viewportOffset.x - midway.x)).toBeLessThan(100)
      frames.flush()
      expectCamera(store, { zoom: 1, offset: { x: 300, y: -150 } })
    })

    it('a move asked for off screen lands when the canvas shows, without a glide', () => {
      const frames = manualFrames()
      const { store } = setup()
      store.getState().setContainerSize({ width: 0, height: 0 })
      store.getState().focusAndCenter('b')
      frames.flush()
      expect(store.getState().viewportOffset).toEqual({ x: 0, y: 0 })
      store.getState().setContainerSize({ width: 1000, height: 800 })
      expectCamera(store, { zoom: 1, offset: { x: -200, y: 250 } })
    })

    it('lands a running move even if hidden and shown between frames', () => {
      const frames = manualFrames()
      const { store } = setup()
      store.getState().focusAndCenter('b')
      frames.flush(2)
      store.getState().setContainerSize({ width: 0, height: 0 })
      store.getState().setContainerSize({ width: 1200, height: 800 })
      expectCamera(store, { zoom: 1, offset: { x: -100, y: 250 } })
    })

    it('a peek on a canvas never shown goes back exactly where it began', () => {
      manualFrames()
      const document = fakeDocument(canvasDocument(nodes))
      const clientState = createClientStateStore()
      clientState.setViewport('c1', { x: 7, y: 8, zoom: 1.5 })
      const store = createCanvasView({ workspaceId: 'ws', canvasId: 'c1', document, clientState, animate: false })
      store.getState().peek('b')
      store.getState().setContainerSize({ width: 1000, height: 800 })
      expect(store.getState().canvasToView({ x: 700, y: 150 }).x).toBeCloseTo(500, 6)
      store.getState().setContainerSize({ width: 0, height: 0 })
      store.getState().peek(null, { instant: true })
      expect(camera(store)).toEqual({ zoom: 1.5, offset: { x: 7, y: 8 } })
    })

    it('a gesture ends a move under way', () => {
      const frames = manualFrames()
      const { store } = setup()
      store.getState().focusAndCenter('b')
      frames.flush(2)
      store.getState().setViewportOffset({ x: 1, y: 2 })
      frames.flush()
      expect(store.getState().viewportOffset).toEqual({ x: 1, y: 2 })
    })

    it('zoom steps stack on where the camera is heading', () => {
      manualFrames()
      const { store } = setup()
      const s = store.getState()
      s.moveCamera({ zoom: s.cameraHeading().zoom + 0.1 })
      s.moveCamera({ zoom: s.cameraHeading().zoom + 0.1 })
      expect(store.getState().cameraHeading().zoom).toBeCloseTo(1.2, 6)
    })
  })

  it('mirrors the viewport once it settles', () => {
    vi.useFakeTimers()
    const { store, clientState } = setup()
    store.getState().setZoomAndOffset(2, { x: 5, y: 6 })
    store.getState().setZoomAndOffset(3, { x: 7, y: 8 })
    expect(clientState.getSnapshot().viewports.c1).toBeUndefined()
    vi.advanceTimersByTime(300)
    expect(clientState.getSnapshot().viewports.c1).toEqual({ x: 7, y: 8, zoom: 3 })
  })

  it('keeps a pending viewport when the view is disposed', () => {
    vi.useFakeTimers()
    const { store, clientState } = setup()
    store.getState().setZoomAndOffset(2, { x: 5, y: 6 })
    store.getState().dispose()
    expect(clientState.getSnapshot().viewports.c1).toEqual({ x: 5, y: 6, zoom: 2 })
  })

  it('starts from the viewport client state remembers', () => {
    const document = fakeDocument(canvasDocument(nodes))
    const clientState = createClientStateStore()
    clientState.setViewport('c1', { x: 7, y: 8, zoom: 1.5 })
    const store = createCanvasView({ workspaceId: 'ws', canvasId: 'c1', document, clientState, animate: false })
    expect(store.getState().zoomLevel).toBe(1.5)
    expect(store.getState().viewportOffset).toEqual({ x: 7, y: 8 })
  })
})
