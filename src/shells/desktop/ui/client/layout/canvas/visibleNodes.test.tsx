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
