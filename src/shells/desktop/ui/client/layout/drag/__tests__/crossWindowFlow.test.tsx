// Cross-window drags end to end, in process. Two client windows (main and a
// detached one), each its own copy of the renderer modules as each is its own
// renderer process: real dock views, dispatcher, runtime, hit testing,
// commit, the desktop drag shell over the IPC (`renderer/drag.ts`) and the
// relay receiver (`crossWindow.ts`). Between them, main's real arbiter
// (`main/crossWindowDrag.ts`), and one document runtime both windows mirror.
// Only the OS boundary is fake: the IPC transport (asynchronous, like
// invoke/send), window positions, the OS cursor and the ghost window.

import { afterEach, beforeAll, describe, expect, it, vi, type Mock } from 'vitest'
import { act } from 'react'
import type { Point } from '@workspace/canvas/contract'
import { MAIN_WINDOW, dockPanels, placementOf, type DockNode, type WorkspaceDocument } from '@workspace/document/contract'
import { add, buildDocument, createTestDocumentRuntime, type TestDocumentRuntime } from '../../../../../../../test/clientWorkspace'
import { createCrossWindowDrag, type CrossWindowDrag as Arbiter, type DragGhost } from '../../../../../main/crossWindowDrag'
import type { Bounds, DesktopApi, DragPayload, DragPointer } from '../../../../../contract'
import type { Scene, SceneSpec } from './harness'

// --- One renderer process per client window ------------------------------------------

async function loadRenderer() {
  vi.resetModules()
  const clientUi = await import('../../../../../../../test/clientUi')
  clientUi.installMockClientUi()
  return {
    harness: await import('./harness'),
    crossWindow: await import('../crossWindow'),
    resolve: await import('../resolve'),
    dragShell: await import('../../../../../renderer/drag'),
    windows: await import('../../windows'),
    windowsPort: await import('../../../../../renderer/windows'),
  }
}
type Renderer = Awaited<ReturnType<typeof loadRenderer>>

let renderers: { main: Renderer; detached: Renderer }
beforeAll(async () => {
  renderers = { main: await loadRenderer(), detached: await loadRenderer() }
  // One wide display holding both windows (jsdom's screen is 0x0, and new
  // windows are clamped to the screens).
  for (const [key, value] of Object.entries({ availLeft: 0, availTop: 0, availWidth: 8000, availHeight: 3000 })) define(window.screen, key, value)
}, 30_000)

// --- The fake OS: window positions, cursor, IPC, ghost ---------------------------------

interface FakeWindow {
  name: string
  contentsId: number
  bounds: Bounds
  scene: Scene
  elementFromPoint: Document['elementFromPoint']
  pointer: Set<(pointer: DragPointer) => void>
  ended: Set<(dragId: string) => void>
  /** Extra latency of this window's `drag.claim` invoke. */
  claimDelayMs: number
  closed: boolean
  stops: (() => void)[]
}

const define = (target: object, key: string, value: unknown) => Object.defineProperty(target, key, { value, configurable: true, writable: true })

/** The OS runs this window's renderer: its position, its size, its DOM. */
function enter(w: FakeWindow): void {
  define(window, 'screenX', w.bounds.x)
  define(window, 'screenY', w.bounds.y)
  define(window, 'innerWidth', w.bounds.width)
  define(window, 'innerHeight', w.bounds.height)
  ;(document as Document).elementFromPoint = w.elementFromPoint
}

const CLAIM_WAIT_MS = 50

interface Os {
  cursor: Point
  fullscreen: boolean
  windows: FakeWindow[]
  ghost: { [K in keyof DragGhost]: Mock<DragGhost[K]> }
  arbiter: Arbiter
  opened: { workspaceId: string; windowId: string; bounds?: Bounds }[]
  closedWindows: { workspaceId: string; windowId: string }[]
}

function createOs(): Os {
  const os = {
    cursor: { x: 0, y: 0 },
    fullscreen: false,
    windows: [] as FakeWindow[],
    ghost: { show: vi.fn<DragGhost['show']>(), move: vi.fn<DragGhost['move']>(), setVisible: vi.fn<DragGhost['setVisible']>(), destroy: vi.fn<DragGhost['destroy']>() },
    opened: [] as Os['opened'],
    closedWindows: [] as Os['closedWindows'],
  } as Os
  let ids = 0
  os.arbiter = createCrossWindowDrag({
    cursor: () => os.cursor,
    windows: () => os.windows.filter((w) => !w.closed).map((w) => ({ contentsId: w.contentsId, bounds: w.bounds })),
    ghost: os.ghost,
    broadcast: (channel, payload, exceptContents) => {
      for (const w of os.windows) {
        if (w.contentsId === exceptContents) continue
        if (channel === 'pointer') send(w, w.pointer, payload as DragPointer)
        else send(w, w.ended, payload as string)
      }
    },
    anyFullscreen: () => os.fullscreen,
    newId: () => `main-${++ids}`,
    pollMs: 5,
    claimWaitMs: CLAIM_WAIT_MS,
  })
  return os
}

/** webContents.send: asynchronous, delivered in the receiving renderer. */
function send<T>(w: FakeWindow, listeners: Set<(value: T) => void>, value: T): void {
  setTimeout(() => {
    if (w.closed) return
    act(() => {
      enter(w)
      for (const listener of [...listeners]) listener(value)
    })
  }, 0)
}

/** ipcRenderer.invoke: asynchronous, handled in main with the sender's id. */
function invoke<T>(fn: () => T | Promise<T>, delayMs = 0): Promise<T> {
  return new Promise((resolve, reject) => {
    setTimeout(() => { Promise.resolve().then(fn).then(resolve, reject) }, delayMs)
  })
}

/** The slice of `window.cateDesktop` the drag and windows code use. */
function desktopApi(os: Os, w: FakeWindow): DesktopApi {
  return {
    drag: {
      start: (payload: DragPayload) => invoke(() => os.arbiter.start(w.contentsId, payload)),
      claim: (dragId: string) => invoke(() => os.arbiter.claim(w.contentsId, dragId), w.claimDelayMs),
      end: (dragId: string, at: { x: number; y: number }) => invoke(() => os.arbiter.end(w.contentsId, dragId, at)),
      cancel: (dragId: string) => invoke(() => os.arbiter.cancel(dragId)),
      onPointer: (listener: (pointer: DragPointer) => void) => { w.pointer.add(listener); return () => { w.pointer.delete(listener) } },
      onEnded: (listener: (dragId: string) => void) => { w.ended.add(listener); return () => { w.ended.delete(listener) } },
    },
    window: { anyFullscreen: () => os.fullscreen },
    windows: {
      open: async (ref: Os['opened'][number]) => { os.opened.push(ref) },
      close: async (ref: Os['closedWindows'][number]) => { os.closedWindows.push(ref) },
      focus: async () => {},
    },
  } as unknown as DesktopApi
}

const MAIN_BOUNDS: Bounds = { x: 1000, y: 1000, width: 1024, height: 768 }
const DETACHED_BOUNDS: Bounds = { x: 3000, y: 1000, width: 1024, height: 768 }

function openWindow(
  os: Os,
  r: Renderer,
  name: string,
  bounds: Bounds,
  runtime: TestDocumentRuntime,
  spec: Omit<SceneSpec, 'doc' | 'runtime' | 'clientId' | 'screenOrigin' | 'shell' | 'features'>,
  isMain: boolean,
): FakeWindow {
  const w = {
    name,
    contentsId: os.windows.length + 1,
    bounds,
    pointer: new Set(),
    ended: new Set(),
    claimDelayMs: 0,
    closed: false,
    stops: [],
  } as unknown as FakeWindow
  os.windows.push(w)
  define(window, 'screenX', bounds.x)
  define(window, 'screenY', bounds.y)
  const api = desktopApi(os, w)
  // What boot.ts installs for drags and windows.
  const shell = r.dragShell.createDragShell(api, () => false)
  w.scene = r.harness.renderScene({
    ...spec,
    doc: runtime.doc,
    runtime,
    clientId: `client-${name}`,
    screenOrigin: { x: bounds.x, y: bounds.y },
    features: ['windows'],
    shell,
  })
  w.elementFromPoint = document.elementFromPoint
  w.stops.push(r.crossWindow.setupCrossWindowDrops(shell.crossWindow!, () => r.resolve.domDropEnvironment(r.windows.canOpenWindow)))
  const port = r.windowsPort.createWindowsPort(api)
  r.windows.installWindowsPort(port)
  w.stops.push(() => r.windows.installWindowsPort(null))
  if (isMain) w.stops.push(r.windows.syncDetachedWindows(r.harness.WS, port))
  return w
}

/** The person's hand: input lands in the window the drag started in, with
 *  the OS cursor kept in step. */
function hand(os: Os, w: FakeWindow) {
  const input = (fn: () => void) => { enter(w); fn() }
  return {
    downOnTab: (panelId: string) => input(() => w.scene.mouse.downOnTab(panelId)),
    downOnNode: (nodeId: string) => input(() => w.scene.mouse.downOnNode(nodeId)),
    /** Past the dead zone, inside the window. */
    arm: () => input(() => w.scene.mouse.dragBy({ x: 20, y: 20 })),
    /** To a screen point, wherever it is. */
    moveToScreen: (screen: Point) => input(() => {
      os.cursor = screen
      w.scene.mouse.moveTo({ x: screen.x - w.bounds.x, y: screen.y - w.bounds.y })
    }),
    up: () => input(() => w.scene.mouse.up()),
    blur: () => input(() => w.scene.mouse.blur()),
    escape: () => input(() => w.scene.mouse.escape()),
  }
}

const inMain = (p: Point): Point => ({ x: MAIN_BOUNDS.x + p.x, y: MAIN_BOUNDS.y + p.y })
const inDetached = (p: Point): Point => ({ x: DETACHED_BOUNDS.x + p.x, y: DETACHED_BOUNDS.y + p.y })

// --- The workspace ------------------------------------------------------------------------

const main = { windowId: MAIN_WINDOW }
const W1 = { windowId: 'W1' }
const rect = (x: number, y: number, w = 200, h = 150) => ({ origin: { x, y }, size: { width: w, height: h } })

/** Main: tabs p1, p2 (stack s1 of its layout) beside a canvas C holding
 *  node N1 (n1). Detached window W1: far (stack ws1 of its layout),
 *  optionally a canvas panel cv2. */
function workspaceDoc(opts: { canvasInDetached?: boolean } = {}): WorkspaceDocument {
  return buildDocument([
    add('p1', { to: 'window', ...main }),
    add('p2', { to: 'window', ...main }),
    add('cv', { to: 'window', ...main }, 'canvas', { canvasId: 'C' }),
    add('n1', { to: 'canvas', canvasId: 'C', nodeId: 'N1', stackId: 'ns1', rect: rect(100, 100) }),
    add('far', { to: 'window', ...W1 }),
    ...(opts.canvasInDetached ? [add('cv2', { to: 'window', ...W1 }, 'canvas', { canvasId: 'D' })] : []),
  ])
}

interface World {
  os: Os
  runtime: TestDocumentRuntime
  main: FakeWindow
  detached: FakeWindow
  doc(): WorkspaceDocument
  /** Ops the runtime applied since `mark`, by sender. */
  opsSince(mark: number): { from: string; kind: string }[]
}

let world: World | null = null

function setup(opts: { canvasInDetached?: boolean } = {}): World {
  const os = createOs()
  const runtime = createTestDocumentRuntime(workspaceDoc(opts))
  const mainWindow = openWindow(os, renderers.main, 'main', MAIN_BOUNDS, runtime, {
    stacks: { s1: { x: 0, y: 0, w: 400, h: 768 } },
    layouts: { [MAIN_WINDOW]: MAIN_LAYOUT },
    canvases: [{ canvasId: 'C', rect: { x: 500, y: 0, w: 524, h: 768 } }],
  }, true)
  const detachedWindow = openWindow(os, renderers.detached, 'detached', DETACHED_BOUNDS, runtime, {
    windowId: 'W1',
    stacks: { ws1: { x: 0, y: 0, w: 1024, h: 768 } },
    layouts: { W1: { kind: 'stack', id: 'ws1', panels: opts.canvasInDetached ? ['far', 'cv2'] : ['far'] } },
  }, false)
  world = {
    os,
    runtime,
    main: mainWindow,
    detached: detachedWindow,
    doc: () => runtime.doc,
    opsSince: (mark) => runtime.applied.slice(mark).map((op) => ({ from: op.opId.clientId, kind: op.kind })),
  }
  return world
}

afterEach(() => {
  if (!world) return
  const { os } = world
  const active = os.arbiter.active()
  if (active) os.arbiter.cancel(active)
  for (const w of [...os.windows].reverse()) {
    enter(w)
    for (const stop of w.stops.splice(0).reverse()) stop()
    w.scene.unmount()
    w.closed = true
  }
  world = null
  document.body.classList.remove('canvas-interacting', 'canvas-dragging')
})

/** Waits out a drop that should do nothing: past the claim wait and the
 *  IPC hops, nothing more arrives. */
const settle = () => new Promise((resolve) => setTimeout(resolve, CLAIM_WAIT_MS * 3))

/** Each client window's own layout of the window it shows. */
const MAIN_LAYOUT: DockNode = {
  kind: 'split', id: 'sp', direction: 'horizontal', ratios: [0.5, 0.5],
  children: [{ kind: 'stack', id: 's1', panels: ['p1', 'p2'] }, { kind: 'stack', id: 's2', panels: ['cv'] }],
}

const detachedWindowsOf = (doc: WorkspaceDocument) => Object.values(doc.windows).filter((w) => w.kind === 'detached')

// --- Scenarios ------------------------------------------------------------------------------

describe('a drag from one client window dropped on another', () => {
  it('a dock tab from the detached window onto main\'s tab bar: one op from main, the emptied window goes', async () => {
    const { os, main: m, detached: d, doc, opsSince, runtime } = setup()
    const mark = runtime.applied.length
    const h = hand(os, d)
    h.downOnTab('far')
    h.arm()
    h.moveToScreen(inMain({ x: 120, y: 15 }))
    await vi.waitFor(() => expect(m.scene.drag().target).toMatchObject({ kind: 'dock-tab', stackId: 's1' }))
    expect(m.scene.drag().source?.origin).toMatchObject({ kind: 'remote' })
    // Main draws the drag; the ghost window hides over an app window.
    expect(os.ghost.show).toHaveBeenCalledWith(expect.objectContaining({ panelId: 'far' }))
    await vi.waitFor(() => expect(os.ghost.setVisible).toHaveBeenLastCalledWith(false))
    h.up()
    await vi.waitFor(() => expect(placementOf(doc(), 'far')).toMatchObject({ kind: 'window', windowId: MAIN_WINDOW }))
    expect(m.scene.layout()).toMatchObject({ children: [{ panels: ['p1', 'p2', 'far'] }, { panels: ['cv'] }] })
    expect(doc().windows.W1).toBeUndefined()
    // The receiver sent the single placement op; the source sent nothing.
    expect(opsSince(mark)).toEqual([{ from: 'client-main', kind: 'placePanel' }])
    expect(m.scene.workspace.state.getSnapshot().activeTabs.s1).toBe('far')
    await vi.waitFor(() => expect(os.closedWindows).toContainEqual({ workspaceId: 'ws', windowId: 'W1' }))
    await vi.waitFor(() => expect(d.scene.drag().pendingDetach).toEqual([]))
    expect(os.arbiter.active()).toBeNull()
    expect(os.ghost.destroy).toHaveBeenCalled()
    expect(m.scene.drag().isDragging).toBe(false)
    expect(d.scene.drag().isDragging).toBe(false)
  })

  it('a canvas node from main onto the detached window\'s tab bar joins its stack, the node goes', async () => {
    const { os, detached: d, doc, opsSince, runtime } = setup()
    const mark = runtime.applied.length
    const h = hand(os, world!.main)
    h.downOnNode('N1')
    h.arm()
    h.moveToScreen(inDetached({ x: 120, y: 15 }))
    await vi.waitFor(() => expect(d.scene.drag().target).toMatchObject({ kind: 'dock-tab', stackId: 'ws1' }))
    h.up()
    await vi.waitFor(() => expect(placementOf(doc(), 'n1')).toMatchObject({ kind: 'window', windowId: 'W1' }))
    expect(doc().windows.W1.panels).toEqual(['far', 'n1'])
    expect(d.scene.layout()).toEqual({ kind: 'stack', id: 'ws1', panels: ['far', 'n1'] })
    expect(doc().canvases.C.nodes.N1).toBeUndefined()
    expect(opsSince(mark)).toEqual([{ from: 'client-detached', kind: 'placePanel' }])
    await vi.waitFor(() => expect(world!.main.scene.drag().pendingDetach).toEqual([]))
  })

  it('a dock tab from main onto the detached window\'s stack edge splits it', async () => {
    const { os, detached: d, doc, opsSince, runtime } = setup()
    const mark = runtime.applied.length
    const h = hand(os, world!.main)
    h.downOnTab('p1')
    h.arm()
    h.moveToScreen(inDetached({ x: 1020, y: 400 }))
    await vi.waitFor(() => expect(d.scene.drag().target).toMatchObject({ kind: 'dock-split', stackId: 'ws1', edge: 'right' }))
    h.up()
    await vi.waitFor(() => expect(placementOf(doc(), 'p1')).toMatchObject({ kind: 'window', windowId: 'W1' }))
    const tree = d.scene.layout()
    expect(tree?.kind === 'split' && tree.children.map((c) => dockPanels(c))).toEqual([['far'], ['p1']])
    expect(doc().windows.main.panels).toEqual(['p2', 'cv'])
    expect(dockPanels(world!.main.scene.layout())).toEqual(['p2', 'cv'])
    expect(opsSince(mark)).toEqual([{ from: 'client-detached', kind: 'placePanel' }])
  })

  it('a dock tab from the detached window onto main\'s canvas becomes a node, the emptied window goes', async () => {
    const { os, main: m, doc, opsSince, runtime } = setup()
    const mark = runtime.applied.length
    const h = hand(os, world!.detached)
    h.downOnTab('far')
    h.arm()
    h.moveToScreen(inMain({ x: 700, y: 400 }))
    await vi.waitFor(() => expect(m.scene.drag().target?.kind).toBe('canvas-add'))
    h.up()
    await vi.waitFor(() => expect(placementOf(doc(), 'far')).toMatchObject({ kind: 'node', dock: { canvasId: 'C' } }))
    expect(doc().windows.W1).toBeUndefined()
    expect(opsSince(mark)).toEqual([{ from: 'client-main', kind: 'placePanel' }])
  })
})

describe('a drop no other window takes', () => {
  it('released outside every window, the source detaches the panel into a new window at the drop point', async () => {
    const { os, main: m, detached: d, doc, opsSince, runtime } = setup()
    const mark = runtime.applied.length
    const h = hand(os, m)
    h.downOnTab('p1')
    h.arm()
    h.moveToScreen({ x: 6000, y: 1500 })
    await vi.waitFor(() => expect(os.ghost.setVisible).toHaveBeenLastCalledWith(true))
    expect(os.ghost.move).toHaveBeenLastCalledWith(6000, 1500)
    h.up()
    await vi.waitFor(() => expect(detachedWindowsOf(doc()).some((w) => w.panels.includes('p1'))).toBe(true))
    const opened = detachedWindowsOf(doc()).find((w) => w.panels.includes('p1'))!
    expect(opsSince(mark)).toEqual([{ from: 'client-main', kind: 'placePanel' }])
    // Main's window sync opens it where the drop was.
    await vi.waitFor(() => expect(os.opened.find((o) => o.windowId === opened.id)?.bounds).toMatchObject({ x: expect.any(Number), y: expect.any(Number) }))
    const bounds = os.opened.find((o) => o.windowId === opened.id)!.bounds!
    expect(bounds.x).toBeLessThanOrEqual(6000)
    expect(bounds.x).toBeGreaterThan(5000)
    // The detached window never saw it: the cursor never entered.
    expect(d.scene.drag().isDragging).toBe(false)
    expect(m.scene.drag().pendingDetach).toEqual([])
  })

  it('the last tab of a detached window dropped outside moves into a new window; the old one goes', async () => {
    const { os, doc, opsSince, runtime } = setup()
    const mark = runtime.applied.length
    const h = hand(os, world!.detached)
    h.downOnTab('far')
    h.arm()
    h.moveToScreen({ x: 6000, y: 1500 })
    await vi.waitFor(() => expect(os.ghost.show).toHaveBeenCalled())
    h.up()
    await vi.waitFor(() => expect(doc().windows.W1).toBeUndefined())
    const windows = detachedWindowsOf(doc())
    expect(windows.map((w) => w.panels)).toEqual([['far']])
    expect(opsSince(mark)).toEqual([{ from: 'client-detached', kind: 'placePanel' }])
  })

  // Main's canvas refuses a canvas panel, so nothing claims the drop; it was
  // released over an app window, so the source cancels instead of detaching.
  it('a canvas panel dropped on the other window\'s canvas is refused there and changes nothing', async () => {
    const { os, main: m, doc, opsSince, runtime } = setup({ canvasInDetached: true })
    const mark = runtime.applied.length
    const h = hand(os, world!.detached)
    h.downOnTab('cv2')
    h.arm()
    h.moveToScreen(inMain({ x: 700, y: 400 }))
    await vi.waitFor(() => expect(m.scene.drag().source?.origin).toMatchObject({ kind: 'remote' }))
    expect(m.scene.drag().target).toBeNull()
    h.up()
    await settle()
    expect(opsSince(mark)).toEqual([])
    expect(placementOf(doc(), 'cv2')).toMatchObject({ kind: 'window', windowId: 'W1' })
  })

  it('a claim that arrives after the claim wait is refused: nobody sends anything and the panel stays', async () => {
    const { os, detached: d, doc, opsSince, runtime } = setup()
    d.claimDelayMs = CLAIM_WAIT_MS * 3
    const mark = runtime.applied.length
    const h = hand(os, world!.main)
    h.downOnTab('p1')
    h.arm()
    h.moveToScreen(inDetached({ x: 120, y: 15 }))
    await vi.waitFor(() => expect(d.scene.drag().target).toMatchObject({ kind: 'dock-tab', stackId: 'ws1' }))
    const before = placementOf(doc(), 'p1')
    h.up()
    await new Promise((resolve) => setTimeout(resolve, CLAIM_WAIT_MS * 4))
    await settle()
    expect(doc().windows.W1.panels).toEqual(['far'])
    expect(placementOf(doc(), 'p1')).toEqual(before)
    expect(opsSince(mark)).toEqual([])
  })
})

describe('a drag that does not finish across windows', () => {
  it('the cursor coming back into the source window cancels the relay; the drop is local', async () => {
    const { os, main: m, detached: d, doc, opsSince, runtime } = setup()
    const mark = runtime.applied.length
    const h = hand(os, m)
    h.downOnTab('p1')
    h.arm()
    h.moveToScreen(inDetached({ x: 120, y: 15 }))
    await vi.waitFor(() => expect(d.scene.drag().target).toMatchObject({ kind: 'dock-tab', stackId: 'ws1' }))
    h.moveToScreen(inMain({ x: 700, y: 400 }))
    await vi.waitFor(() => expect(d.scene.drag().isDragging).toBe(false))
    expect(os.arbiter.active()).toBeNull()
    expect(os.ghost.destroy).toHaveBeenCalled()
    expect(m.scene.drag().target?.kind).toBe('canvas-add')
    h.up()
    await settle()
    // The detached window's leftover target never became a claim that stuck.
    expect(placementOf(doc(), 'p1')).toMatchObject({ kind: 'node', dock: { canvasId: 'C' } })
    expect(doc().windows.W1.panels).toEqual(['far'])
    expect(opsSince(mark)).toEqual([{ from: 'client-main', kind: 'placePanel' }])
  })

  it.each(['blur', 'escape'] as const)('%s mid-flight cancels in both windows and changes nothing', async (how) => {
    const { os, main: m, detached: d, doc, opsSince, runtime } = setup()
    const before = doc()
    const mark = runtime.applied.length
    const h = hand(os, m)
    h.downOnNode('N1')
    h.arm()
    h.moveToScreen(inDetached({ x: 120, y: 15 }))
    await vi.waitFor(() => expect(d.scene.drag().target).toMatchObject({ kind: 'dock-tab', stackId: 'ws1' }))
    h[how]()
    expect(m.scene.drag().isDragging).toBe(false)
    await vi.waitFor(() => expect(d.scene.drag().isDragging).toBe(false))
    await settle()
    expect(os.arbiter.active()).toBeNull()
    expect(os.ghost.destroy).toHaveBeenCalled()
    expect(opsSince(mark)).toEqual([])
    expect(doc()).toBe(before)
  })

  it('while any window is fullscreen the drag never leaves its window and a drop outside does nothing', async () => {
    const { os, main: m, detached: d, doc, opsSince, runtime } = setup()
    os.fullscreen = true
    const mark = runtime.applied.length
    const h = hand(os, m)
    h.downOnTab('p1')
    h.arm()
    h.moveToScreen(inDetached({ x: 120, y: 15 }))
    // Outside the window with no new window allowed: no target at all.
    expect(m.scene.drag().target).toBeNull()
    await settle()
    expect(d.scene.drag().isDragging).toBe(false)
    expect(os.ghost.show).not.toHaveBeenCalled()
    expect(os.arbiter.active()).toBeNull()
    h.up()
    await settle()
    expect(opsSince(mark)).toEqual([])
    expect(m.scene.workspace.layouts.stackOf('p1')).toBe('s1')
  })
})
