import React, { act } from 'react'
import { createRoot } from 'react-dom/client'
import { expect, it, vi } from 'vitest'
import { createDocument, type WorkspaceDocument } from '@workspace/document/contract'
import { createCanvasView } from './store'
import { CanvasViewProvider } from './context'

const h = vi.hoisted(() => ({
  panels: {
    editor: { id: 'editor', type: 'editor', title: 'Files', fields: {} },
    review: { id: 'review', type: 'review', title: 'Review', fields: {} },
  },
  canvases: {} as WorkspaceDocument['canvases'],
}))
vi.mock('../../document', () => ({
  useDocument: (_ws: string, select: (doc: unknown) => unknown) => select({ panels: h.panels, canvases: h.canvases, worktrees: {} }),
  useClientState: (_ws: string, select: (state: unknown) => unknown) => select({ activeTabs: {} }),
}))
vi.mock('./worktree', () => ({ useWorktreeMembership: () => ({ groups: [], colorById: {} }) }))

import Minimap from './Minimap'

function documentWithNodes(): WorkspaceDocument {
  const doc = createDocument()
  const node = (id: string, x: number, panel: string) => ({
    id,
    rect: { origin: { x, y: 0 }, size: { width: 600, height: 400 } },
    dock: { kind: 'stack' as const, id: `stack-${id}`, panels: [panel] },
  })
  doc.canvases.c = {
    id: 'c',
    nodes: { one: node('one', 0, 'editor'), two: node('two', 700, 'review') },
    areas: { api: { id: 'api', rect: { origin: { x: -100, y: -100 }, size: { width: 3000, height: 800 } }, title: 'API' } },
    notes: { far: { id: 'far', rect: { origin: { x: 9000, y: 0 }, size: { width: 240, height: 160 } }, text: 'hi' } }, skills: {},
  }
  h.canvases = doc.canvases
  return doc
}

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
it('colours each node by its active panel type', () => {
  const doc = documentWithNodes()
  const store = createCanvasView({
    workspaceId: 'ws',
    canvasId: 'c',
    animate: false,
    document: { getSnapshot: () => doc, subscribe: () => () => {}, propose: () => ({ ok: true }) },
  })
  act(() => store.getState().setContainerSize({ width: 1000, height: 800 }))
  const host = document.createElement('div')
  const root = createRoot(host)
  try {
    act(() => root.render(<CanvasViewProvider store={store}><Minimap workspaceId="ws" /></CanvasViewProvider>))
    const colors = [...host.querySelectorAll<HTMLElement>('[style]')].map(element => element.getAttribute('style') ?? '')
    for (const type of ['editor', 'review']) {
      expect(colors.some((style) => style.includes(`var(--panel-${type}, var(--surface-4))`))).toBe(true)
    }
    // Areas and notes show behind the nodes, and the map reaches them.
    expect(host.querySelector('[data-minimap-item="area"]')).not.toBeNull()
    const far = host.querySelector<HTMLElement>('[data-minimap-item="note"]')!
    expect(parseFloat(far.style.left) + parseFloat(far.style.width)).toBeLessThanOrEqual(172)
  } finally {
    act(() => root.unmount())
    store.getState().dispose()
  }
})

it('a click glides there; a drag follows the pointer at once', () => {
  vi.useFakeTimers()
  const doc = documentWithNodes()
  const store = createCanvasView({
    workspaceId: 'ws',
    canvasId: 'c',
    document: { getSnapshot: () => doc, subscribe: () => () => {}, propose: () => ({ ok: true }) },
  })
  act(() => store.getState().setContainerSize({ width: 1000, height: 800 }))
  const host = document.createElement('div')
  const root = createRoot(host)
  document.body.append(host)
  try {
    act(() => root.render(<CanvasViewProvider store={store}><Minimap workspaceId="ws" /></CanvasViewProvider>))
    const offset = () => store.getState().viewportOffset
    const start = offset()
    act(() => { host.firstElementChild!.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, clientX: 120, clientY: 60 })) })
    const clicked = store.getState().cameraHeading()
    expect(offset()).toEqual(start)
    act(() => vi.advanceTimersToNextFrame())
    expect(offset()).not.toEqual(start)
    expect(store.getState().viewToCanvas({ x: 500, y: 400 }).x).not.toBeCloseTo(clicked.center.x, 0)

    act(() => { window.dispatchEvent(new MouseEvent('mousemove', { clientX: 100, clientY: 60 })) })
    const dragged = store.getState().viewToCanvas({ x: 500, y: 400 })
    expect(dragged.x).toBeLessThan(clicked.center.x)
    act(() => vi.advanceTimersByTime(1000))
    expect(store.getState().viewToCanvas({ x: 500, y: 400 })).toEqual(dragged)
  } finally {
    act(() => root.unmount())
    host.remove()
    store.getState().dispose()
    vi.useRealTimers()
  }
})
