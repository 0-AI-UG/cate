// The canvas view end to end over a real client document store: nodes mount,
// the world transform follows the viewport, and the e2e surface drives it.

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import * as React from 'react'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { rect } from '@workspace/canvas/contract'
import { createClientIdentity, installClientIdentity } from '@client/connections'
import { clientStateFor, documentStoreFor, windowLayoutsFor } from '@client/document'
import { canvasViewFor, resetCanvasViews, setCanvasAnimations } from './registry'
import { canvasDocument } from './testing.canvas'
import { openTestDocument, testRelationHost } from './testing'
import { createCanvasE2E } from './e2e'
import { CanvasView } from './CanvasView'
import { CanvasPanelList } from './CanvasPanelList'
import { clientSettingsTable } from '../../../../settings'
import { installCanvasSettings } from './settings'
import { useCanvasUi } from './uiState'
import { RepositoryUiProvider } from '../../../workspace/repository'
import { fakeHost } from '../../../workspace/repository/testing'
import { attachSessions, registerPanelDefinitions } from '@client/host'
import { preloadPanelViews, registerPanelView } from '../../host/views'
import { soleSelectedItem } from './selection'
import { FILE_REFS_MIME } from '@workspace/files/contract'
import { installFileDropHandler } from '../drag/fileDrop'
import { PANEL_DEFINITIONS } from '@panels/definitions'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let container: HTMLDivElement
let root: Root
let closeDoc: () => void
let relations: ReturnType<typeof testRelationHost>

beforeEach(() => {
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} })
  setCanvasAnimations(false)
  relations = testRelationHost()
  closeDoc = openTestDocument('ws', canvasDocument([
    { nodeId: 'n1', panelId: 'p1', rect: rect(0, 0, 300, 200) },
    { nodeId: 'n2', panelId: 'p2', rect: rect(400, 0, 300, 200) },
  ]))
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
  vi.unstubAllGlobals()
  installClientIdentity(null)
})

async function frames(n = 4) {
  for (let i = 0; i < n; i++) await act(() => new Promise<void>((r) => requestAnimationFrame(() => r())))
}

describe('CanvasView', () => {
  it('counts as shown while it is on screen', () => {
    expect(useCanvasUi.getState().shown).toBe(0)
    act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
    expect(useCanvasUi.getState().shown).toBe(1)
    act(() => root.render(null))
    expect(useCanvasUi.getState().shown).toBe(0)
  })

  it('shows one relation port beside the focused node only', async () => {
    relations.uninstall()
    relations = testRelationHost({ definitions: [...PANEL_DEFINITIONS] })
    act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
    await frames()
    expect(container.querySelectorAll('button[aria-label="Connect panel"]')).toHaveLength(0)
    act(() => canvasViewFor('ws', 'c1')!.getState().focusNode('n1'))
    await frames()
    const layer = container.querySelector('[data-panel-connection-handles-for="n1"]')!
    expect(layer.querySelectorAll('button[aria-label="Connect panel"]')).toHaveLength(1)
    expect(container.querySelectorAll('button[aria-label="Connect panel"]')).toHaveLength(1)
  })

  it('a click on the floor of an area selects it, the innermost one, and a drag there selects panels', async () => {
    const add = (id: string, at: ReturnType<typeof rect>) => documentStoreFor('ws')!.propose({ kind: 'addArea', canvasId: 'c1', area: { id, rect: at, title: id } })
    add('outer', rect(-100, -100, 1000, 800))
    add('inner', rect(0, 300, 300, 300))
    act(() => root.render(<RepositoryUiProvider host={fakeHost()}><CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" /></RepositoryUiProvider>))
    await frames()
    act(() => canvasViewFor('ws', 'c1')!.getState().setZoomAndOffset(1, { x: 0, y: 0 }))
    const surface = container.querySelector('[data-canvas-container]')!
    const drag = (from: [number, number], to = from) => act(() => {
      surface.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0, clientX: from[0], clientY: from[1] }))
      if (to !== from) window.dispatchEvent(new MouseEvent('mousemove', { clientX: to[0], clientY: to[1] }))
      window.dispatchEvent(new MouseEvent('mouseup', { clientX: to[0], clientY: to[1] }))
    })
    const selected = () => soleSelectedItem(canvasViewFor('ws', 'c1')!.getState())?.id
    drag([500, 500])
    expect(selected()).toBe('outer')
    drag([100, 450])
    expect(selected()).toBe('inner')
    drag([350, 250], [450, 150])
    expect(selected()).toBeUndefined()
    expect(canvasViewFor('ws', 'c1')!.getState().selection).toEqual(['n2'])
    // Panels and items together; the area it is drawn in stays out.
    installClientIdentity(createClientIdentity({ device: { name: 'd', publicKey: 'FP' }, features: [] }))
    act(() => { documentStoreFor('ws')!.propose({ kind: 'addNote', canvasId: 'c1', note: { id: 'note', rect: rect(420, 220, 100, 60), text: '' } }) })
    drag([350, 250], [450, 150])
    expect(canvasViewFor('ws', 'c1')!.getState()).toMatchObject({ selection: ['n2'], selectedItems: [{ kind: 'note', id: 'note' }] })
    drag([2000, 2000])
    expect(selected()).toBeUndefined()
  })

  it('pans and zooms while the person points at a spot of their own, which stays under the pointer', async () => {
    act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
    await frames()
    const store = canvasViewFor('ws', 'c1')!
    const state = () => store.getState()
    act(() => {
      state().setContainerSize({ width: 1000, height: 800 })
      state().setZoomAndOffset(1, { x: 0, y: 0 })
      state().beginPlacement({ subject: { kind: 'panel', type: 'terminal' }, availability: 'new', existing: [], onCancelled: () => {} })
      state().setFreeArmed(true)
      // Over empty canvas again, not where the offered spots took the camera.
      state().setZoomAndOffset(1, { x: 0, y: 0 })
    })
    const surface = document.querySelector('[data-placement-surface]')!
    const at = { bubbles: true, cancelable: true, clientX: 600, clientY: 600 }
    act(() => { surface.dispatchEvent(new MouseEvent('mousemove', at)) })
    await frames()
    /** Off the pointer by no more than the snap to the grid. */
    const underPointer = () => {
      const { point, size } = state().pendingPlacement!.freeGhost!
      const pointer = state().viewToCanvas({ x: 600, y: 600 })
      expect(Math.abs(point.x + size.width / 2 - pointer.x)).toBeLessThanOrEqual(20)
      expect(Math.abs(point.y + size.height / 2 - pointer.y)).toBeLessThanOrEqual(20)
    }
    underPointer()
    act(() => { surface.dispatchEvent(new WheelEvent('wheel', { ...at, ctrlKey: true, deltaY: 40 })) })
    await act(() => vi.waitFor(() => expect(state().zoomLevel).toBeLessThan(0.7)))
    // The zoom glides: until it stands still.
    for (let last = NaN; last !== state().zoomLevel;) {
      last = state().zoomLevel
      await frames()
    }
    underPointer()
    const before = state().viewportOffset
    act(() => { surface.dispatchEvent(new WheelEvent('wheel', { ...at, deltaX: 0, deltaY: 150 })) })
    await frames()
    expect(state().viewportOffset.y).toBe(before.y - 150)
    underPointer()
    // A right drag pans too.
    const dragged = state().viewportOffset
    act(() => {
      surface.dispatchEvent(new MouseEvent('mousedown', { ...at, button: 2 }))
      surface.dispatchEvent(new MouseEvent('mousemove', { ...at, clientX: 540 }))
    })
    await frames()
    act(() => { surface.dispatchEvent(new MouseEvent('mouseup', { ...at, clientX: 540, button: 2 })) })
    expect(state().viewportOffset.x).toBe(dragged.x - 60)
    expect(state().pendingPlacement).not.toBeNull()
  })

  it('mounts the nodes and moves the world with the viewport', async () => {
    act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
    await frames()
    expect(container.querySelectorAll('[data-node-id]')).toHaveLength(2)
    const e2e = createCanvasE2E()
    expect(e2e.activeCanvas()).toEqual({ workspaceId: 'ws', canvasId: 'c1', canvasPanelId: 'canvas-panel' })
    act(() => { e2e.setZoom(2); e2e.setViewportOffset({ x: 10, y: 20 }) })
    const world = container.querySelector<HTMLElement>('[data-canvas-world]')!
    expect(world.style.transform).toBe('scale(2) translate(5px, 10px)')
  })

  it('mounts a panel exposed by fast zoom-out before the next staging frame', () => {
    vi.useFakeTimers()
    try {
      const store = canvasViewFor('ws', 'c1')!
      act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
      act(() => store.getState().setContainerSize({ width: 300, height: 300 }))
      const node = () => container.querySelector('[data-node-id="n2"]')
      expect(node()).toBeNull()

      // Jump from beyond the overscan (x=375) to inside the viewport (x=240).
      act(() => store.getState().setZoomAndOffset(0.6, { x: 0, y: 0 }))
      const world = container.querySelector<HTMLElement>('[data-canvas-world]')!
      expect(world.style.transform).toBe('scale(0.6) translate(0px, 0px)')
      const exposed = node()
      expect(exposed).not.toBeNull()

      act(() => store.getState().setZoomAndOffset(1, { x: 0, y: 0 }))
      expect(node()).toBe(exposed)
      act(() => vi.advanceTimersByTime(120))
      expect(node()).toBeNull()
    } finally { vi.useRealTimers() }
  })

  it('shows a frame in place of a node that is not mounted, and only then', () => {
    vi.useFakeTimers()
    try {
      const store = canvasViewFor('ws', 'c1')!
      act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
      act(() => store.getState().setContainerSize({ width: 300, height: 300 }))
      const shown = () => [!!container.querySelector('[data-node-id="n2"]'), !!container.querySelector('[data-node-frame="n2"]')]
      expect(shown()).toEqual([false, true])
      act(() => store.getState().setZoomAndOffset(0.6, { x: 0, y: 0 }))
      expect(shown()).toEqual([true, false])
    } finally { vi.useRealTimers() }
  })

  it('a new panel animates in as a frame while the camera glides to it, and its view mounts when it lands', () => {
    vi.useFakeTimers()
    try {
      setCanvasAnimations(true)
      const store = canvasViewFor('ws', 'c1')!
      act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
      act(() => store.getState().setContainerSize({ width: 300, height: 300 }))
      act(() => {
        documentStoreFor('ws')!.propose({
          kind: 'addPanel',
          record: { id: 'p3', type: 'terminal', title: 'p3', fields: {} },
          at: { to: 'canvas', canvasId: 'c1', nodeId: 'n3', stackId: 's3', rect: rect(0, 1000, 300, 200) },
        })
        store.getState().focusAndCenter('n3')
      })
      const frame = () => container.querySelector<HTMLElement>('[data-node-frame="n3"]')
      expect(frame()!.style.opacity).toBe('0')
      act(() => { vi.advanceTimersToNextFrame(); vi.advanceTimersToNextFrame() })
      expect(store.getState().gliding).toBe(true)
      expect(frame()!.style.opacity).toBe('1')
      for (let i = 0; i < 100 && store.getState().gliding; i++) {
        expect(container.querySelector('[data-node-id="n3"]')).toBeNull()
        act(() => { vi.advanceTimersToNextFrame() })
      }
      act(() => { vi.advanceTimersToNextFrame() })
      expect(frame()).toBeNull()
      expect(container.querySelector<HTMLElement>('[data-node-id="n3"]')!.style.opacity).toBe('1')
    } finally { vi.useRealTimers() }
  })

  it('a closed panel keeps its tab and content while its node fades out, and takes no input', async () => {
    relations.uninstall()
    relations = testRelationHost({ definitions: [...PANEL_DEFINITIONS] })
    registerPanelDefinitions(PANEL_DEFINITIONS)
    let state: { rev: number; snapshot: string; subject: string } | null = { rev: 1, snapshot: 'the screen', subject: 'terminal' }
    const listeners = new Set<() => void>()
    const connection = {
      subscribeSession: (panelId: string) => ({
        panelId,
        getSnapshot: () => state,
        subscribe: (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener) } },
        send: async () => {},
        release: () => {},
      }),
    }
    const stopSessions = attachSessions({ get: () => connection as never, subscribe: () => () => {} })
    registerPanelView('terminal', async () => ({ default: ({ snapshot, record }) => <div data-test-view>{record.id}: {String(snapshot)}</div> }))
    try {
      await preloadPanelViews(['terminal'])
      setCanvasAnimations(true)
      const store = canvasViewFor('ws', 'c1')!
      act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
      await frames()
      const node = () => container.querySelector<HTMLElement>('[data-node-id="n1"]')
      const view = node()!.querySelector('[data-test-view]')!
      const text = node()!.textContent
      expect(view.textContent).toBe('p1: the screen')

      act(() => { documentStoreFor('ws')!.propose({ kind: 'removePanels', ids: ['p1'] }) })
      // Its session ends too.
      act(() => { state = null; for (const listener of [...listeners]) listener() })
      expect(store.getState().nodes.n1.animationState).toBe('exiting')
      expect(node()!.querySelector('[data-test-view]')).toBe(view)
      expect(node()!.textContent).toBe(text)
      expect(node()!.hasAttribute('inert')).toBe(true)
      await act(() => vi.waitFor(() => expect(store.getState().nodes.n1).toBeUndefined()))
      expect(node()).toBeNull()
    } finally { stopSessions() }
  })

  it('a node offers Move into Dock instead of maximize: its tab goes after the canvas panel', async () => {
    act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
    await frames()
    // This client draws the main window.
    const layouts = windowLayoutsFor('ws')!
    layouts.arrange('main')
    const node = container.querySelector('[data-node-id="n1"]')!
    expect(node.querySelector('[aria-label="Maximize"]')).toBeNull()
    act(() => node.querySelector<HTMLButtonElement>('[aria-label="Move into Dock"]')!.click())
    await frames()
    const doc = documentStoreFor('ws')!.getSnapshot()
    expect(doc.windows.main.panels).toEqual(['canvas-panel', 'p1'])
    expect(layouts.layoutOf('main')).toMatchObject({ kind: 'stack', panels: ['canvas-panel', 'p1'] })
    expect(doc.canvases.c1.nodes.n1).toBeUndefined()
    expect(clientStateFor('ws')!.getSnapshot().focusedPanelId).toBe('p1')
  })

  it('e2e moves and worktree seeding are document ops', async () => {
    act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
    await frames()
    const e2e = createCanvasE2E()
    act(() => e2e.moveNode('n2', { x: 420, y: 40 }))
    await act(async () => {})
    expect(documentStoreFor('ws')!.getSnapshot().canvases.c1.nodes.n2.rect.origin).toEqual({ x: 420, y: 40 })
    const seeded = e2e.seedWorktrees([{ color: 'green' }, { color: 'blue' }])
    expect(seeded).toHaveLength(2)
    expect(e2e.tagNodeWorktree('n2', seeded[1].id)).toBe(true)
    expect(documentStoreFor('ws')!.getSnapshot().panels.p2.worktreeId).toBe(seeded[1].id)
    await frames()
    expect(e2e.worktreeDebug()).toMatchObject({ liveWorktrees: 2, taggedNodes: 1, distinctGroups: 1 })
  })

  it('switches between the select and hand tools with one toolbar button', async () => {
    act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
    await frames()
    const tool = (name: string) => document.querySelector<HTMLButtonElement>(`button[aria-label="${name} tool"]`)
    expect(tool('Hand')).toBeNull()
    act(() => tool('Select')!.click())
    expect(useCanvasUi.getState().activeTool).toBe('hand')
    expect(tool('Select')).toBeNull()
    act(() => tool('Hand')!.click())
    expect(useCanvasUi.getState().activeTool).toBe('select')
  })

  it('lists the panels on a client without canvas', () => {
    act(() => root.render(<CanvasPanelList workspaceId="ws" canvasId="c1" />))
    const items = [...container.querySelectorAll<HTMLElement>('[data-canvas-list-item]')].map((el) => el.dataset.canvasListItem)
    expect(items).toEqual(['p1', 'p2'])
  })
})


it('applies the first trackpad delta immediately and drops pending movement on app blur', async () => {
  act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
  await frames()
  const api = createCanvasE2E()
  act(() => { api.setZoom(1); api.setViewportOffset({ x: 0, y: 0 }) })
  const canvas = container.querySelector<HTMLElement>('[data-canvas-container]')!
  const world = container.querySelector<HTMLElement>('[data-canvas-world]')!
  const wheel = () => canvas.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true, deltaX: 4, deltaY: 2 }))
  act(() => { wheel(); wheel() })
  expect(world.style.transform).toBe('scale(1) translate(-4px, -2px)')
  expect(document.body.classList.contains('canvas-interacting')).toBe(true)
  act(() => { window.dispatchEvent(new Event('blur')); window.dispatchEvent(new Event('focus')) })
  expect(document.body.classList.contains('canvas-interacting')).toBe(false)
  act(() => { wheel() })
  expect(world.style.transform).toBe('scale(1) translate(-8px, -4px)')
  expect(document.body.classList.contains('canvas-interacting')).toBe(true)
  await frames(1)
  expect(world.style.transform).toBe('scale(1) translate(-8px, -4px)')
})

it('the wallpaper stays still while the canvas pans and zooms in front of it', async () => {
  const values = { ...clientSettingsTable.defaults, canvasBackgroundImagePath: 'builtin:mesa' }
  installCanvasSettings({ client: { get: (key) => values[key], subscribe: () => () => {} } })
  const decode = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, 'decode')
  HTMLImageElement.prototype.decode = async () => {}
  try {
    act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
    await frames()
    const wallpaper = container.querySelector<HTMLElement>('[data-canvas-wallpaper]')!
    const world = container.querySelector<HTMLElement>('[data-canvas-world]')!
    const before = wallpaper.outerHTML
    act(() => canvasViewFor('ws', 'c1')!.getState().setZoomAndOffset(2, { x: 100, y: 40 }))
    await frames()
    expect(world.style.transform).toBe('scale(2) translate(50px, 20px)')
    expect(container.querySelector('[data-canvas-wallpaper]')).toBe(wallpaper)
    expect(wallpaper.outerHTML).toBe(before)
    expect(world.contains(wallpaper)).toBe(false)
  } finally {
    installCanvasSettings(null)
    if (decode) Object.defineProperty(HTMLImageElement.prototype, 'decode', decode)
    else delete (HTMLImageElement.prototype as Partial<HTMLImageElement>).decode
  }
})

it('Ctrl+scroll and a pinch zoom at the cursor, over a panel too, and release the canvas after', async () => {
  act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
  await frames()
  const store = canvasViewFor('ws', 'c1')!
  act(() => store.getState().setZoomAndOffset(1, { x: 0, y: 0 }))
  act(() => {
    container.querySelector('[data-node-id="n1"]')!.dispatchEvent(
      new WheelEvent('wheel', { bubbles: true, cancelable: true, ctrlKey: true, deltaY: -50, clientX: 100, clientY: 60 }))
  })
  await act(() => vi.waitFor(() => expect(store.getState().zoomLevel).toBe(1.5)))
  // The canvas point under the cursor stays under it.
  const { viewportOffset } = store.getState()
  expect((100 - viewportOffset.x) / 1.5).toBeCloseTo(100)
  expect((60 - viewportOffset.y) / 1.5).toBeCloseTo(60)
  expect(document.body.classList.contains('canvas-zooming')).toBe(false)
})

it('a file dropped on the canvas opens at the canvas point under the cursor', async () => {
  const openFiles = vi.fn()
  installFileDropHandler({ openFiles })
  act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
  await frames()
  act(() => canvasViewFor('ws', 'c1')!.getState().setZoomAndOffset(2, { x: 100, y: 40 }))
  const event = new MouseEvent('drop', { bubbles: true, cancelable: true, clientX: 500, clientY: 240 })
  const refs = { refs: [{ workspaceId: 'ws', path: '/r/a.ts' }] }
  Object.defineProperty(event, 'dataTransfer', { value: { types: [FILE_REFS_MIME], getData: () => JSON.stringify(refs), items: [], files: [] } })
  try {
    act(() => { container.querySelector('[data-canvas-container]')!.dispatchEvent(event) })
    await vi.waitFor(() => expect(openFiles).toHaveBeenCalledExactlyOnceWith('ws', ['/r/a.ts'], { near: 'canvas-panel', position: { x: 200, y: 100 } }, null))
  } finally { installFileDropHandler(null) }
})

it('a scroll holds the canvas until it goes quiet, or until the canvas goes away', async () => {
  act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
  await frames()
  const held = () => document.body.classList.contains('canvas-interacting')
  const wheel = () => act(() => {
    container.querySelector('[data-canvas-container]')!.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true, deltaX: 4, deltaY: 2 }))
  })
  wheel()
  expect(held()).toBe(true)
  await vi.waitFor(() => expect(held()).toBe(false))
  wheel()
  expect(held()).toBe(true)
  act(() => root.render(null))
  expect(held()).toBe(false)
})

it('starts a fresh pan after idle even when the previous frame and quiet timer were delayed', async () => {
  act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
  await frames()
  const api = createCanvasE2E()
  act(() => { api.setZoom(1); api.setViewportOffset({ x: 0, y: 0 }) })
  let now = 1000
  vi.spyOn(performance, 'now').mockImplementation(() => now)
  const pending = new Map<number, FrameRequestCallback>()
  let id = 0
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => { pending.set(++id, callback); return id })
  vi.stubGlobal('cancelAnimationFrame', (id: number) => pending.delete(id))
  const canvas = container.querySelector<HTMLElement>('[data-canvas-container]')!
  const world = container.querySelector<HTMLElement>('[data-canvas-world]')!
  const wheel = () => canvas.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true, deltaX: 4, deltaY: 2 }))
  act(() => { wheel(); wheel() })
  expect(world.style.transform).toBe('scale(1) translate(-4px, -2px)')
  // Input can be processed before an overdue timer/frame after backgrounding.
  now += 1000
  act(() => { wheel() })
  expect(world.style.transform).toBe('scale(1) translate(-8px, -4px)')
  act(() => { for (const callback of pending.values()) callback(now) })
  expect(world.style.transform).toBe('scale(1) translate(-8px, -4px)')
  act(() => window.dispatchEvent(new Event('blur')))
  expect(document.body.classList.contains('canvas-interacting')).toBe(false)
})

it('coalesces high-rate drag input and flushes the final movement on release', async () => {
  act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
  await frames()
  const api = createCanvasE2E()
  act(() => { api.setZoom(1); api.setViewportOffset({ x: 0, y: 0 }) })
  const canvas = container.querySelector<HTMLElement>('[data-canvas-container]')!
  const world = container.querySelector<HTMLElement>('[data-canvas-world]')!
  act(() => {
    canvas.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 1, clientX: 100, clientY: 100 }))
    for (let i = 1; i <= 20; i++) canvas.dispatchEvent(new MouseEvent('mousemove', { bubbles: true, buttons: 4, clientX: 100 + i * 5, clientY: 100 + i * 2 }))
  })
  expect(world.style.transform).toBe('scale(1) translate(0px, 0px)')
  await frames(1)
  expect(world.style.transform).toBe('scale(1) translate(100px, 40px)')
  act(() => {
    canvas.dispatchEvent(new MouseEvent('mousemove', { bubbles: true, buttons: 4, clientX: 210, clientY: 150 }))
    window.dispatchEvent(new MouseEvent('mouseup', { bubbles: true, button: 1 }))
  })
  expect(world.style.transform).toBe('scale(1) translate(110px, 50px)')
  expect(document.body.classList.contains('canvas-interacting')).toBe(false)
})

it('releases temporary compositor layers after canvas interaction settles', async () => {
  act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
  await frames()
  act(() => createCanvasE2E().setViewportOffset({ x: 70, y: 30 }))
  const world = container.querySelector<HTMLElement>('[data-canvas-world]')!
  expect(world.classList.contains('canvas-world-moving')).toBe(true)
  expect(world.style.willChange).toBe('transform')
  await act(() => new Promise(resolve => setTimeout(resolve, 700)))
  expect(world.classList.contains('canvas-world-moving')).toBe(false)
  expect(world.style.willChange).toBe('auto')
})

it('preserves the restored camera across initial and sidebar resize observations', () => {
  let resize: ResizeObserverCallback
  vi.stubGlobal('ResizeObserver', class {
    constructor(callback: ResizeObserverCallback) { resize = callback }
    observe() {}
    disconnect() {}
  })
  const camera = { x: -125, y: 87, zoom: 1.5 }
  clientStateFor('ws')!.setViewport('c1', camera)
  act(() => root.render(<CanvasView workspaceId="ws" canvasId="c1" canvasPanelId="canvas-panel" />))
  const canvas = container.querySelector<HTMLElement>('[data-canvas-container]')!
  const bounds = vi.spyOn(canvas, 'getBoundingClientRect')
  for (const width of [1000, 900, 800]) {
    bounds.mockReturnValue({ left: 0, right: width, width } as DOMRect)
    act(() => resize([{ target: canvas, contentRect: { width, height: 700 }, borderBoxSize: [], contentBoxSize: [], devicePixelContentBoxSize: [] } as unknown as ResizeObserverEntry], {} as ResizeObserver))
    expect(clientStateFor('ws')!.getSnapshot().viewports.c1).toEqual(camera)
  }
  expect(container.querySelector<HTMLElement>('[data-canvas-world]')!.style.transform).toBe('scale(1.5) translate(-83.33333333333333px, 58px)')
})
