// CanvasNode wiring: connection ports, the drag-source look, and routing a
// press to a node drag, a group move (the whole selection, never collapsed
// first) or a tab detach. The drag layer and the dock are fakes.

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import * as React from 'react'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { rect } from '@workspace/canvas/contract'
import { applyOp, type WorkspaceDocument } from '@workspace/document/contract'
import { canvasViewFor, resetCanvasViews, setCanvasAnimations } from './registry'
import { installCanvasDrag, type CanvasDragPort, type CanvasDragState, type CanvasNodeDragSource, type CanvasTabDragSource } from './ports'
import { canvasDocument } from './testing.canvas'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { documentStoreFor } from '@client/document'
import { openTestDocument, testRelationHost } from './testing'
import { focusedNodeId } from './selection'
import type { CanvasViewStore } from './store'
import { CanvasViewProvider } from './context'
import { installCanvasSlots, type NodeDockProps } from './slots'
import CanvasNode from './CanvasNode'
import { useCanvasUi } from './uiState'
import { useDragStore } from '../drag'
import { INITIAL_DRAG_STATE, type DragState } from '../drag/types'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

function FakeDock({ dock, onTabBarMouseDown, trailingControls }: NodeDockProps) {
  const stack = dock.kind === 'stack' ? dock : null
  return (
    <div data-dock-stack-id={stack?.id}>
      <div className="dock-tab-bar" onMouseDown={(e) => onTabBarMouseDown?.(e)}>
        {stack?.panels.map((id) => (
          <span key={id} data-tab-panel-id={id} onMouseDown={(e) => { e.stopPropagation(); onTabBarMouseDown?.(e, id) }}>{id}</span>
        ))}
        {trailingControls}
      </div>
      <div data-panel-surface />
    </div>
  )
}

function fakeDrag() {
  let state: CanvasDragState = { dragging: false, ghosted: {} }
  const listeners = new Set<() => void>()
  const port: CanvasDragPort & { nodeDrags: CanvasNodeDragSource[]; tabDrags: CanvasTabDragSource[]; set(next: CanvasDragState): void } = {
    nodeDrags: [],
    tabDrags: [],
    getState: () => state,
    subscribe: (l) => { listeners.add(l); return () => { listeners.delete(l) } },
    beginNodeDrag: (_e, source) => { port.nodeDrags.push(source) },
    beginTabDrag: (_e, source) => { port.tabDrags.push(source) },
    wasDragged: () => false,
    set(next) {
      state = next
      for (const l of [...listeners]) l()
    },
  }
  return port
}

let container: HTMLDivElement
let root: Root
let closeDoc: () => void
let relations: ReturnType<typeof testRelationHost>
let drag: ReturnType<typeof fakeDrag>

function open(doc: WorkspaceDocument): CanvasViewStore {
  closeDoc = openTestDocument('ws', doc)
  return canvasViewFor('ws', 'c1')!
}

function render(store: CanvasViewStore, nodeIds: string[]) {
  act(() => root.render(
    <CanvasViewProvider store={store}>
      {nodeIds.map((id) => (
        <CanvasNode key={id} workspaceId="ws" canvasId="c1" nodeId={id} isFocused={focusedNodeId(store.getState()) === id} />
      ))}
    </CanvasViewProvider>,
  ))
}

function mouseDown(el: Element) {
  act(() => { el.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0 })) })
}

beforeEach(() => {
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} })
  setCanvasAnimations(false)
  installCanvasSlots({ NodeDock: FakeDock })
  relations = testRelationHost({ definitions: [...PANEL_DEFINITIONS] })
  drag = fakeDrag()
  installCanvasDrag(drag)
  container = document.createElement('div')
  document.body.appendChild(container)
  act(() => { root = createRoot(container) })
})

afterEach(() => {
  act(() => root.unmount())
  container.remove()
  resetCanvasViews()
  closeDoc()
  relations.uninstall()
  installCanvasDrag(null)
  vi.unstubAllGlobals()
})

const threeNodes = () => canvasDocument([
  { nodeId: 'n1', panelId: 'p1', rect: rect(100, 100, 300, 200) },
  { nodeId: 'n2', panelId: 'p2', rect: rect(500, 100, 300, 200) },
  { nodeId: 'n3', panelId: 'p3', rect: rect(900, 100, 300, 200) },
])

/** A drag of n1, as the drag layer holds it. */
function nodeDragState(target: DragState['target']): DragState {
  return {
    ...INITIAL_DRAG_STATE,
    isDragging: true,
    source: {
      workspaceId: 'ws',
      panelId: 'p1',
      origin: { kind: 'canvas-node', canvasId: 'c1', nodeId: 'n1' },
    },
    target,
  }
}

const visibility = (nodeId: string) => container.querySelector<HTMLElement>(`[data-node-id="${nodeId}"]`)!.style.visibility

const twoNodes = () => canvasDocument([
  { nodeId: 'n1', panelId: 'p1', rect: rect(100, 100, 300, 200) },
  { nodeId: 'n2', panelId: 'p2', rect: rect(500, 100, 300, 200) },
])

describe('CanvasNode', () => {
  it('a node outside the focused worktree recedes without turning see-through', () => {
    const store = open(threeNodes())
    render(store, ['n1'])
    const node = () => container.querySelector<HTMLElement>('[data-node-id="n1"]')!
    expect(node().querySelector('[data-worktree-dim]')).toBeNull()
    act(() => useCanvasUi.getState().setFocusedWorktree('other'))
    expect(node().querySelector('[data-worktree-dim]')).not.toBeNull()
    expect(node().style.opacity).toBe('1')
    act(() => useCanvasUi.getState().clearWorktreeLens())
    expect(node().querySelector('[data-worktree-dim]')).toBeNull()
  })

  it('hides the drag source while the ghost stands in', () => {
    const store = open(twoNodes())
    act(() => store.getState().focusNode('n1'))
    render(store, ['n1'])
    act(() => drag.set({ dragging: true, ghosted: { n1: { x: 180, y: 160 } } }))
    const node = container.querySelector<HTMLElement>('[data-node-id="n1"]')!
    expect(node.style.left).toBe('100px')
    expect(node.style.visibility).toBe('hidden')
    expect(node.querySelector('[data-panel-surface]')).not.toBeNull()
    expect(container.querySelector('[data-resize-frame-for="n1"]')).toBeNull()
    act(() => drag.set({ dragging: false, ghosted: {} }))
    expect(container.querySelector('[data-resize-frame-for="n1"]')).not.toBeNull()
  })

  it('a tab bar press on a single node drags the node', () => {
    const store = open(twoNodes())
    render(store, ['n1', 'n2'])
    mouseDown(container.querySelector('[data-node-id="n1"] [data-tab-panel-id="p1"]')!)
    expect(drag.nodeDrags).toEqual([{ workspaceId: 'ws', canvasId: 'c1', nodeId: 'n1', panelId: 'p1' }])
    expect(drag.tabDrags).toEqual([])
  })

  it.each([
    ['the tab bar', '[data-node-id="n1"] .dock-tab-bar'],
    ['the dim overlay', '[data-node-id="n1"] [data-unfocused-overlay]'],
  ])('a press on a selected node (%s) moves all that is selected by the same distance, as one op', async (_where, selector) => {
    const note = { id: 'n', rect: rect(100, 600, 200, 100), text: '' }
    const store = open(applyOp(threeNodes(), { kind: 'addNote', canvasId: 'c1', note }).doc)
    act(() => store.getState().select({ nodes: ['n1', 'n2'], items: [{ kind: 'note', id: 'n' }] }))
    render(store, ['n1', 'n2', 'n3'])
    const grabbed = container.querySelector(selector)!
    mouseDown(grabbed)
    act(() => { window.dispatchEvent(new MouseEvent('mousemove', { clientX: 60, clientY: 40 })) })
    // They move themselves: no ghost stands in, and nothing is sent yet.
    expect(drag.nodeDrags).toEqual([])
    expect(store.getState().nodes.n2.origin).toEqual({ x: 560, y: 140 })
    const canvas = () => documentStoreFor('ws')!.getSnapshot().canvases.c1
    expect(canvas().nodes.n2.rect.origin).toEqual({ x: 500, y: 100 })
    act(() => {
      grabbed.dispatchEvent(new MouseEvent('mouseup', { bubbles: true, clientX: 60, clientY: 40 }))
      grabbed.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    expect([canvas().nodes.n1, canvas().nodes.n2, canvas().nodes.n3, canvas().notes.n].map((thing) => thing.rect.origin))
      .toEqual([{ x: 160, y: 140 }, { x: 560, y: 140 }, { x: 900, y: 100 }, { x: 160, y: 640 }])
    // The click that ends the move does not collapse the selection.
    expect(store.getState().selection).toEqual(['n1', 'n2'])
    expect(store.getState().selectedItems).toEqual([{ kind: 'note', id: 'n' }])
    await act(() => new Promise<void>((done) => { setTimeout(done, 0) }))
  })

  it('a locked node of a moving group stays, and Escape puts the rest back', () => {
    const store = open(threeNodes())
    act(() => { store.getState().toggleLock('n2'); store.getState().selectNodes(['n1', 'n2', 'n3']) })
    render(store, ['n1', 'n2', 'n3'])
    mouseDown(container.querySelector('[data-node-id="n1"] .dock-tab-bar')!)
    act(() => { window.dispatchEvent(new MouseEvent('mousemove', { clientX: 60, clientY: 0 })) })
    const xs = () => ['n1', 'n2', 'n3'].map((id) => store.getState().nodes[id].origin.x)
    expect(xs()).toEqual([160, 500, 960])
    act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })) })
    act(() => { window.dispatchEvent(new MouseEvent('mouseup')) })
    expect(xs()).toEqual([100, 500, 900])
  })

  it('a tab press in a multi-tab node detaches that tab', () => {
    let doc = twoNodes()
    doc = applyOp(doc, {
      kind: 'addPanel',
      record: { id: 'p3', type: 'terminal', title: 'p3', fields: {} },
      at: { to: 'stack', dock: { canvasId: 'c1', nodeId: 'n1' }, stackId: 'stack-n1' },
    }).doc
    const store = open(doc)
    render(store, ['n1'])
    mouseDown(container.querySelector('[data-node-id="n1"] [data-tab-panel-id="p3"]')!)
    expect(drag.tabDrags).toEqual([{ workspaceId: 'ws', canvasId: 'c1', nodeId: 'n1', stackId: 'stack-n1', panelId: 'p3' }])
    expect(drag.nodeDrags).toEqual([])
  })

  it('a locked node does not drag', () => {
    const store = open(twoNodes())
    act(() => store.getState().toggleLock('n1'))
    render(store, ['n1'])
    mouseDown(container.querySelector('[data-node-id="n1"] .dock-tab-bar')!)
    expect(drag.nodeDrags).toEqual([])
  })

  /** The size n1 ends with after its bottom right corner is dragged far inward. */
  function shrink(doc: WorkspaceDocument) {
    const store = open(doc)
    render(store, ['n1'])
    act(() => {
      container.querySelector('[data-resize-frame-for="n1"] [data-resize-overlay="bottomRight"]')!
        .dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0, clientX: 1000, clientY: 1000 }))
    })
    act(() => {
      window.dispatchEvent(new MouseEvent('mousemove', { clientX: 0, clientY: 0, buttons: 1 }))
      window.dispatchEvent(new MouseEvent('mouseup', { clientX: 0, clientY: 0 }))
    })
    return store.getState().nodes.n1.size
  }
  const oneNode = (width: number, height: number) => canvasDocument([{ nodeId: 'n1', panelId: 'p1', rect: rect(100, 100, width, height) }])

  it('a node shrinks to what its dock needs', () => {
    expect(shrink(oneNode(1000, 800))).toEqual({ width: 320, height: 220 })
  })

  it('a split node keeps room for both panes, its border and its grab strip', () => {
    const { doc, error } = applyOp(oneNode(1000, 800), {
      kind: 'addPanel',
      record: { id: 'p2', type: 'terminal', title: 'p2', fields: {} },
      at: { to: 'split', dock: { canvasId: 'c1', nodeId: 'n1' }, beside: 'stack-n1', side: 'right', splitId: 'sp', stackId: 's2' },
    })
    expect(error).toBeUndefined()
    expect(shrink(doc)).toEqual({ width: 643, height: 244 })
  })

  it('a node already below its minimum does not jump up when resized', () => {
    expect(shrink(oneNode(300, 200))).toEqual({ width: 300, height: 200 })
  })
})

// These drive the real drag store through the real port, no fake in between.
describe('CanvasNode with the real drag layer', () => {
  beforeEach(() => { installCanvasDrag(null) })
  afterEach(() => { act(() => useDragStore.setState({ ...INITIAL_DRAG_STATE, pendingDetach: [] })) })

  it('hides the dragged node while its ghost stands in, and only that', () => {
    const store = open(threeNodes())
    render(store, ['n1', 'n2', 'n3'])
    const reposition = { kind: 'canvas-reposition', workspaceId: 'ws', canvasId: 'c1', nodeId: 'n1', origin: { x: 160, y: 140 }, zoom: 1 } as const
    act(() => useDragStore.getState().applyDragState(nodeDragState(reposition)))
    expect([visibility('n1'), visibility('n2'), visibility('n3')]).toEqual(['hidden', '', ''])

    // Still hidden while the ghost is off this canvas (no reposition target).
    act(() => useDragStore.getState().applyDragState(nodeDragState(null)))
    expect([visibility('n1'), visibility('n2'), visibility('n3')]).toEqual(['hidden', '', ''])

    act(() => useDragStore.getState().applyDragState(INITIAL_DRAG_STATE))
    expect([visibility('n1'), visibility('n2'), visibility('n3')]).toEqual(['', '', ''])
  })

  it('keeps a dragged-out node hidden until its detach settles', () => {
    const store = open(threeNodes())
    render(store, ['n1', 'n2'])
    act(() => useDragStore.getState().beginPendingDetach('p1', 'n1'))
    expect([visibility('n1'), visibility('n2')]).toEqual(['hidden', ''])
    act(() => useDragStore.getState().endPendingDetach('p1'))
    expect(visibility('n1')).toBe('')
  })
})
