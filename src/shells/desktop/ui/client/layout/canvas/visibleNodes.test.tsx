import React, { act } from 'react'
import { createRoot } from 'react-dom/client'
import { expect, it, vi } from 'vitest'
import { rect } from '@workspace/canvas/contract'
import { createCanvasView } from './store'
import { canvasDocument, fakeDocument } from './testing.canvas'
import { useMountedNodeIds } from './visibleNodes'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

function testMounts(xs: number[], keep = new Set<string>()) {
  vi.useFakeTimers()
  const document = fakeDocument(canvasDocument(xs.map((x, i) => ({
    nodeId: `n${i}`, panelId: `p${i}`, rect: rect(x, 0, 200, 200),
  }))))
  const store = createCanvasView({ workspaceId: 'test', canvasId: 'c1', document, animate: false })
  store.getState().setContainerSize({ width: 1000, height: 800 })
  const host = globalThis.document.createElement('div')
  const root = createRoot(host)
  function Nodes() { return <>{useMountedNodeIds(store, keep).join(',')}</> }
  return {
    store,
    document,
    render: () => act(() => root.render(<Nodes />)),
    mounted: () => host.textContent,
    frame: () => act(() => vi.advanceTimersToNextFrame()),
    dispose: () => { act(() => root.unmount()); store.getState().dispose(); vi.useRealTimers() },
  }
}

it('budgets offscreen mounts and lets exposed nodes jump the queue in creation order', () => {
  const { store, render, mounted, frame, dispose } = testMounts([0, 1450, 1550, 1400, 1420])
  try {
    render()
    expect(mounted()).toBe('n0')
    // At 80%, all four offscreen nodes enter overscan. Stage one per frame.
    act(() => store.getState().setZoom(0.8))
    expect(mounted()).toBe('n0')
    frame()
    expect(mounted()).toBe('n0,n1')
    // At 70%, n3 and n4 enter the viewport while n2 is still queued.
    act(() => store.getState().setZoom(0.7))
    expect(mounted()).toBe('n0,n1,n3,n4')
    frame()
    expect(mounted()).toBe('n0,n1,n2,n3,n4')
  } finally { dispose() }
})

it('mounts all it shows at once when the canvas comes on screen, and the rest one per frame', () => {
  const { store, render, mounted, frame, dispose } = testMounts([0, 300, 600, 1100, 1150])
  try {
    render()
    expect(mounted()).toBe('n0,n1,n2')
    frame()
    expect(mounted()).toBe('n0,n1,n2,n3')
    dispose()
  } finally { store.getState().dispose() }
  // Its size may only come once it is in the page.
  const late = testMounts([0, 300, 600, 1100])
  try {
    late.store.getState().setContainerSize({ width: 0, height: 0 })
    late.render()
    act(() => late.store.getState().setContainerSize({ width: 1000, height: 800 }))
    expect(late.mounted()).toBe('n0,n1,n2')
  } finally { late.dispose() }
})

it('prefetches new nodes during pan and prunes trailing nodes after settling', () => {
  const { store, render, mounted, frame, dispose } = testMounts([0, 1200, 1650, 2150, 5000])
  try {
    render()
    expect(mounted()).toBe('n0')
    frame()
    expect(mounted()).toBe('n0,n1')
    // n2 enters overscan before it reaches the visible right edge (1400).
    act(() => store.getState().setViewportOffset({ x: -400, y: 0 }))
    expect(mounted()).toBe('n0,n1')
    frame()
    expect(mounted()).toBe('n0,n1,n2')
    act(() => store.getState().setViewportOffset({ x: -500, y: 0 }))
    expect(mounted()).toBe('n0,n1,n2')
    act(() => vi.advanceTimersByTime(120))
    expect(mounted()).toBe('n1,n2')
    act(() => store.getState().setViewportOffset({ x: -4500, y: 0 }))
    expect(mounted()).toBe('n1,n2,n4')
  } finally { dispose() }
})

it('keeps focused, locked and native-surface nodes mounted beyond the margin', () => {
  const { store, render, mounted, frame, dispose } = testMounts([5000, 6000, 7000, 8000], new Set(['p2']))
  store.getState().focusNode('n0')
  store.getState().toggleLock('n1')
  try {
    render()
    frame()
    frame()
    expect(mounted()).toBe('n0,n1,n2')
    act(() => store.getState().unfocus())
    expect(mounted()).toBe('n1,n2')
    act(() => store.getState().toggleLock('n1'))
    expect(mounted()).toBe('n2')
  } finally { dispose() }
})

it('mounts nothing but the focused node while the camera glides, then one node per frame', () => {
  const { store, render, mounted, frame, dispose } = testMounts([0, 1450, 1700, 1950, 9000])
  try {
    render()
    act(() => store.getState().moveCamera({ zoom: 0.4 }))
    frame()
    act(() => store.getState().focusNode('n4'))
    for (let i = 0; i < 100 && store.getState().gliding; i++) {
      expect(['n0', 'n0,n4']).toContain(mounted())
      frame()
    }
    expect(store.getState()).toMatchObject({ gliding: false, zoomLevel: 0.4 })
    expect(mounted()).toBe('n0,n4')
    frame()
    expect(mounted()).toBe('n0,n1,n4')
    frame()
    frame()
    expect(mounted()).toBe('n0,n1,n2,n3,n4')
  } finally { dispose() }
})

it('mounts what is in view at once when the person takes over a glide', () => {
  const { store, render, mounted, frame, dispose } = testMounts([0, 1450])
  try {
    render()
    act(() => store.getState().moveCamera({ zoom: 0.4 }))
    frame()
    act(() => store.getState().setZoom(0.5))
    expect(store.getState().gliding).toBe(false)
    expect(mounted()).toBe('n0,n1')
  } finally { dispose() }
})

it('mounts a new focused node once the camera has landed, before the others', () => {
  const { store, document, render, mounted, frame, dispose } = testMounts([0, 1450])
  try {
    render()
    act(() => {
      store.getState().moveCamera({ zoom: 0.4 })
      document.propose({
        kind: 'addPanel',
        record: { id: 'p9', type: 'terminal', title: 'p9', fields: {} },
        at: { to: 'canvas', canvasId: 'c1', nodeId: 'new', stackId: 's9', rect: rect(400, 0, 200, 200) },
      })
      store.getState().focusNode('new')
    })
    expect(store.getState().nodes.new).toBeDefined()
    for (let i = 0; i < 100 && store.getState().gliding; i++) {
      expect(mounted()).toBe('n0')
      frame()
    }
    expect(store.getState()).toMatchObject({ gliding: false, zoomLevel: 0.4 })
    frame()
    expect(mounted()).toBe('n0,new')
    frame()
    expect(mounted()).toBe('n0,n1,new')
  } finally { dispose() }
})
