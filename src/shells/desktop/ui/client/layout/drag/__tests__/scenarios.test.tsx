// End-to-end drag scenarios over the document model: real dispatcher,
// runtime, hit testing and commit, asserting the document the drop produced.

import { afterEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { MAIN_WINDOW, dockOf, dockPanels, placementOf, type DocChange, type DockNode } from '@workspace/document/contract'
import { add, buildDocument } from '../../../../../../../test/clientWorkspace'
import type { CrossWindowPort, DragGhostPort } from '../ports'
import { beginDrag } from '../useDragOp'
import { DragOverlay } from '../Overlay'
import { createRoot } from 'react-dom/client'
import { WS, renderScene, type Scene } from './harness'

const main = { windowId: MAIN_WINDOW }
const stack = (id: string, ...panels: string[]): DockNode => ({ kind: 'stack', id, panels })
const row = (...children: DockNode[]): DockNode => ({ kind: 'split', id: 'sp', direction: 'horizontal', children, ratios: children.map(() => 1 / children.length) })
/** This client's main window layout. */
const layout = (tree: DockNode) => ({ [MAIN_WINDOW]: tree })
const rect = (x: number, y: number, w = 200, h = 150) => ({ origin: { x, y }, size: { width: w, height: h } })

let scene: Scene | null = null
afterEach(() => {
  scene?.unmount()
  scene = null
  document.body.classList.remove('canvas-interacting', 'canvas-dragging')
})

function canvasDoc(extra: DocChange[] = []) {
  return buildDocument([
    add('cv', { to: 'window', ...main }, 'canvas', { canvasId: 'C' }),
    add('n1', { to: 'canvas', canvasId: 'C', nodeId: 'N1', stackId: 'ns1', rect: rect(100, 100) }),
    ...extra,
  ])
}

const canvasAt = (extra = {}) => ({ canvasId: 'C', rect: { x: 0, y: 0, w: 1000, h: 800 }, ...extra })

describe('canvas node drags', () => {
  it('moves a node by the exact client delta at zoom 1, in one op', () => {
    scene = renderScene({ doc: canvasDoc(), canvases: [canvasAt()] })
    const before = scene.workspace.document.seq
    scene.mouse.downOnNode('N1')
    scene.mouse.moveBy({ x: 50, y: 30 })
    scene.mouse.moveBy({ x: 10, y: 10 })
    // Nothing is sent while the pointer moves.
    expect(scene.workspace.document.seq).toBe(before)
    scene.mouse.up()
    expect(scene.doc().canvases.C.nodes.N1.rect).toEqual(rect(160, 140))
    expect(scene.workspace.document.seq).toBe(before + 1)
  })

  it('a canvas-space delta is the screen delta over the zoom', () => {
    scene = renderScene({ doc: canvasDoc(), canvases: [canvasAt({ zoom: 0.5 })] })
    scene.mouse.downOnNode('N1')
    scene.mouse.moveBy({ x: 100, y: 0 })
    scene.mouse.moveBy({ x: 10, y: 0 })
    scene.mouse.up()
    expect(scene.doc().canvases.C.nodes.N1.rect.origin.x).toBeCloseTo(100 + 110 / 0.5, 0)
  })

  it('a grabbed member of a selection moves the whole group by the same delta', () => {
    const doc = canvasDoc([
      add('n2', { to: 'canvas', canvasId: 'C', nodeId: 'N2', stackId: 'ns2', rect: rect(400, 100) }),
      add('n3', { to: 'canvas', canvasId: 'C', nodeId: 'N3', stackId: 'ns3', rect: rect(700, 100) }),
    ])
    scene = renderScene({ doc, canvases: [canvasAt()], selection: { C: ['N1', 'N2', 'N3'] } })
    scene.mouse.downOnNode('N2')
    scene.mouse.moveBy({ x: 50, y: 30 })
    scene.mouse.moveBy({ x: 10, y: 10 })
    scene.mouse.up()
    const nodes = scene.doc().canvases.C.nodes
    expect([nodes.N1, nodes.N2, nodes.N3].map((n) => n.rect.origin)).toEqual([{ x: 160, y: 140 }, { x: 460, y: 140 }, { x: 760, y: 140 }])
  })

  it('a 3px nudge does not start a drag', () => {
    scene = renderScene({ doc: canvasDoc(), canvases: [canvasAt()] })
    scene.mouse.downOnNode('N1')
    scene.mouse.moveBy({ x: 3, y: 0 })
    scene.mouse.up()
    expect(scene.drag().isDragging).toBe(false)
    expect(scene.doc().canvases.C.nodes.N1.rect).toEqual(rect(100, 100))
  })

  it('a drop on another canvas moves the panel there and removes the emptied node', () => {
    const doc = canvasDoc([
      add('cv2', { to: 'window', ...main }, 'canvas', { canvasId: 'D' }),
    ])
    scene = renderScene({ doc, canvases: [{ canvasId: 'C', rect: { x: 0, y: 0, w: 400, h: 800 } }, { canvasId: 'D', rect: { x: 500, y: 0, w: 400, h: 800 } }] })
    scene.mouse.downOnNode('N1')
    scene.mouse.moveTo({ x: 600, y: 400 })
    scene.mouse.moveBy({ x: 5, y: 5 })
    scene.mouse.up()
    expect(scene.doc().canvases.C.nodes.N1).toBeUndefined()
    expect(placementOf(scene.doc(), 'n1')).toMatchObject({ kind: 'node', dock: { canvasId: 'D' } })
  })

  it('while dragging, the source is the node; blur cancels', () => {
    scene = renderScene({ doc: canvasDoc(), canvases: [canvasAt()] })
    scene.mouse.downOnNode('N1')
    scene.mouse.moveBy({ x: 20, y: 20 })
    expect(scene.drag().source?.origin).toMatchObject({ kind: 'canvas-node', nodeId: 'N1' })
    scene.mouse.blur()
    expect(scene.drag().isDragging).toBe(false)
    expect(scene.doc().canvases.C.nodes.N1.rect).toEqual(rect(100, 100))
  })

  it('a second press during a drag is ignored; a second mouseup is harmless', () => {
    const doc = canvasDoc([add('n2', { to: 'canvas', canvasId: 'C', nodeId: 'N2', stackId: 'ns2', rect: rect(400, 400) })])
    scene = renderScene({ doc, canvases: [canvasAt()] })
    scene.mouse.downOnNode('N1')
    scene.mouse.moveBy({ x: 10, y: 10 })
    scene.mouse.downOnNode('N2')
    expect(scene.drag().source?.origin).toMatchObject({ nodeId: 'N1' })
    scene.mouse.up()
    scene.mouse.up()
    expect(scene.drag().isDragging).toBe(false)
  })

  it('a press while another gesture runs starts no drag; the next press does', () => {
    scene = renderScene({ doc: canvasDoc(), canvases: [canvasAt()] })
    document.body.classList.add('canvas-interacting')
    scene.mouse.downOnNode('N1')
    scene.mouse.dragBy({ x: 60, y: 40 })
    scene.mouse.up()
    expect(scene.drag().isDragging).toBe(false)
    expect(scene.doc().canvases.C.nodes.N1.rect).toEqual(rect(100, 100))
    document.body.classList.remove('canvas-interacting')
    scene.mouse.downOnNode('N1')
    scene.mouse.dragBy({ x: 60, y: 40 })
    scene.mouse.up()
    expect(scene.doc().canvases.C.nodes.N1.rect).toEqual(rect(160, 140))
  })

  it('a node dropped on the middle of another node moves there and docks nowhere', () => {
    const doc = canvasDoc([add('n2', { to: 'canvas', canvasId: 'C', nodeId: 'N2', stackId: 'ns2', rect: rect(500, 100, 400, 400) })])
    scene = renderScene({ doc, canvases: [canvasAt({ miniDocks: true })] })
    // The grab is at (40, 10) in the node, so it lands over the body of N2.
    scene.mouse.downOnNode('N1')
    scene.mouse.dragBy({ x: 560, y: 190 })
    scene.mouse.up()
    expect(dockPanels(dockOf(scene.doc(), { canvasId: 'C', nodeId: 'N2' }))).toEqual(['n2'])
    expect(scene.doc().canvases.C.nodes.N1.rect).toEqual(rect(660, 290))
  })

  it('the ghost of a node keeps the cursor where it grabbed the node, at the canvas zoom', () => {
    scene = renderScene({ doc: canvasDoc(), canvases: [canvasAt({ zoom: 0.5 })] })
    const host = document.createElement('div')
    document.body.append(host)
    const root = createRoot(host)
    act(() => root.render(<DragOverlay />))
    // The node shows at (50, 50); it is grabbed 20px right and 10px down of that.
    scene.mouse.downOnNode('N1', { x: 70, y: 60 })
    scene.mouse.moveTo({ x: 300, y: 250 })
    const ghost = document.querySelector<HTMLElement>('[data-drag-overlay-ghost]')!
    expect([ghost.style.left, ghost.style.top, ghost.style.width, ghost.style.height]).toEqual(['280px', '240px', '100px', '75px'])
    act(() => root.unmount())
    host.remove()
  })
})

describe('leaving the window', () => {
  function shell() {
    const ghost: DragGhostPort = { show: vi.fn(), hide: vi.fn() }
    const crossWindow: CrossWindowPort = {
      begin: vi.fn(),
      cancel: vi.fn(),
      release: vi.fn().mockResolvedValue({ claimed: false, overAppWindow: false }),
      onPointer: () => () => {},
      onEnd: () => () => {},
      claim: vi.fn(),
    }
    return { ghost, crossWindow }
  }

  it('shows the native ghost outside, and an unclaimed drop detaches into a new window', async () => {
    const ports = shell()
    scene = renderScene({ doc: canvasDoc(), canvases: [canvasAt()], features: ['windows'], shell: ports })
    scene.mouse.downOnNode('N1')
    scene.mouse.dragBy({ x: 60, y: 60 })
    scene.mouse.moveTo({ x: 2000, y: 400 })
    expect(ports.ghost.show).toHaveBeenCalledWith(expect.objectContaining({ workspaceId: WS, panelId: 'n1' }), { x: 3000, y: 1400 })
    expect(ports.crossWindow.begin).toHaveBeenCalled()
    scene.mouse.up()
    await vi.waitFor(() => expect(Object.values(scene!.doc().windows).some((w) => w.kind === 'detached')).toBe(true))
    const detached = Object.values(scene.doc().windows).find((w) => w.kind === 'detached')!
    expect(detached.panels).toEqual(['n1'])
    expect(scene.doc().canvases.C.nodes.N1).toBeUndefined()
    expect(scene.drag().pendingDetach).toEqual([])
  })

  it('a drop another window claimed sends nothing from here', async () => {
    const ports = shell()
    ;(ports.crossWindow.release as ReturnType<typeof vi.fn>).mockResolvedValue({ claimed: true, overAppWindow: true })
    scene = renderScene({ doc: canvasDoc(), canvases: [canvasAt()], features: ['windows'], shell: ports })
    const seq = scene.workspace.document.seq
    scene.mouse.downOnNode('N1')
    scene.mouse.dragBy({ x: 60, y: 60 })
    scene.mouse.moveTo({ x: 2000, y: 400 })
    scene.mouse.up()
    await vi.waitFor(() => expect(ports.crossWindow.release).toHaveBeenCalled())
    expect(scene.workspace.document.seq).toBe(seq)
  })

  it('an unclaimed drop over another app window changes nothing and shows the node again', async () => {
    const ports = shell()
    ;(ports.crossWindow.release as ReturnType<typeof vi.fn>).mockResolvedValue({ claimed: false, overAppWindow: true })
    scene = renderScene({ doc: canvasDoc(), canvases: [canvasAt()], features: ['windows'], shell: ports })
    const seq = scene.workspace.document.seq
    scene.mouse.downOnNode('N1')
    scene.mouse.dragBy({ x: 60, y: 60 })
    scene.mouse.moveTo({ x: 2000, y: 400 })
    scene.mouse.up()
    await vi.waitFor(() => expect(ports.crossWindow.release).toHaveBeenCalled())
    await vi.waitFor(() => expect(scene!.drag().pendingDetach).toEqual([]))
    expect(scene.workspace.document.seq).toBe(seq)
    expect(scene.doc().canvases.C.nodes.N1).toBeDefined()
  })

  it('coming back cancels the relay, and the drop moves the node here', () => {
    const ports = shell()
    scene = renderScene({ doc: canvasDoc(), canvases: [canvasAt()], features: ['windows'], shell: ports })
    scene.mouse.downOnNode('N1')
    scene.mouse.dragBy({ x: 60, y: 60 })
    scene.mouse.moveTo({ x: 2000, y: 400 })
    scene.mouse.moveTo({ x: 300, y: 300 })
    expect(ports.ghost.hide).toHaveBeenCalled()
    expect(ports.crossWindow.cancel).toHaveBeenCalled()
    scene.mouse.up()
    // Grabbed at (140, 110), 40px right and 10px down of its corner.
    expect(scene.doc().canvases.C.nodes.N1.rect.origin).toEqual({ x: 260, y: 290 })
    expect(Object.values(scene.doc().windows).some((w) => w.kind === 'detached')).toBe(false)
  })

  it('a group never leaves the window', async () => {
    const ports = shell()
    const doc = canvasDoc([add('n2', { to: 'canvas', canvasId: 'C', nodeId: 'N2', stackId: 'ns2', rect: rect(400, 100) })])
    scene = renderScene({ doc, canvases: [canvasAt()], features: ['windows'], shell: ports, selection: { C: ['N1', 'N2'] } })
    scene.mouse.downOnNode('N1')
    scene.mouse.dragBy({ x: 60, y: 60 })
    scene.mouse.moveTo({ x: 2000, y: 400 })
    scene.mouse.up()
    await Promise.resolve()
    expect(ports.ghost.show).not.toHaveBeenCalled()
    expect(scene.doc().canvases.C.nodes.N1.rect).toEqual(rect(100, 100))
    expect(scene.doc().canvases.C.nodes.N2.rect).toEqual(rect(400, 100))
  })
})

describe('dock tab drags', () => {
  const stacks = { s1: { x: 0, y: 0, w: 400, h: 600 }, s2: { x: 400, y: 0, w: 400, h: 600 } }

  it('a lone tab dropped on its own tab bar previews and changes nothing', () => {
    const doc = buildDocument([add('p1', { to: 'window', ...main })])
    scene = renderScene({ doc, stacks, layouts: layout(stack('s1', 'p1')) })
    const seq = scene.workspace.document.seq
    scene.mouse.downOnTab('p1')
    scene.mouse.dragBy({ x: 20, y: 5 })
    scene.mouse.moveTo({ x: 120, y: 20 })
    expect(scene.drag().target).toMatchObject({ kind: 'dock-tab', stackId: 's1' })
    scene.mouse.up()
    expect(scene.workspace.document.seq).toBe(seq)
  })

  it('a tab dropped on another stack becomes a tab there', () => {
    const doc = buildDocument([
      add('p1', { to: 'window', ...main }),
      add('p2', { to: 'window', ...main }),
      add('p3', { to: 'window', ...main }),
    ])
    scene = renderScene({ doc, stacks, layouts: layout(row(stack('s1', 'p1', 'p2'), stack('s2', 'p3'))) })
    const seq = scene.workspace.document.seq
    scene.mouse.downOnTab('p1')
    scene.mouse.dragBy({ x: 20, y: 5 })
    scene.mouse.moveTo({ x: 600, y: 15 })
    scene.mouse.up()
    expect(scene.layout()).toEqual(row(stack('s1', 'p2'), stack('s2', 'p3', 'p1')))
    expect(scene.workspace.state.getSnapshot().activeTabs.s2).toBe('p1')
    // Arranging a window is this client's own: no document op.
    expect(scene.workspace.document.seq).toBe(seq)
    expect(scene.workspace.document.pending).toHaveLength(0)
  })

  it('a tab dropped on a stack edge splits there', () => {
    const doc = buildDocument([
      add('p1', { to: 'window', ...main }),
      add('p2', { to: 'window', ...main }),
    ])
    scene = renderScene({ doc, stacks: { s1: { x: 0, y: 0, w: 800, h: 600 } }, layouts: layout(stack('s1', 'p1', 'p2')) })
    scene.mouse.downOnTab('p2')
    scene.mouse.dragBy({ x: 20, y: 5 })
    scene.mouse.moveTo({ x: 795, y: 300 })
    expect(scene.drag().target).toMatchObject({ kind: 'dock-split', edge: 'right' })
    scene.mouse.up()
    const tree = scene.layout()
    expect(tree?.kind === 'split' && tree.children.map((c) => dockPanels(c))).toEqual([['p1'], ['p2']])
    expect(scene.doc().windows.main.panels).toEqual(['p1', 'p2'])
  })

  it('a tab dragged out onto a canvas becomes a node there', () => {
    const doc = canvasDoc([
      add('p1', { to: 'window', ...main }),
      add('p2', { to: 'window', ...main }),
    ])
    scene = renderScene({ doc, stacks: { s0: { x: 0, y: 0, w: 260, h: 600 } }, layouts: layout(row(stack('s0', 'p1'), stack('s1', 'cv', 'p2'))), canvases: [{ canvasId: 'C', rect: { x: 400, y: 0, w: 600, h: 600 } }] })
    scene.mouse.downOnTab('p2')
    scene.mouse.dragBy({ x: 30, y: 30 })
    scene.mouse.moveTo({ x: 700, y: 300 })
    expect(scene.drag().target?.kind).toBe('canvas-add')
    scene.mouse.up()
    expect(dockPanels(scene.layout())).toEqual(['p1', 'cv'])
    expect(placementOf(scene.doc(), 'p2')).toMatchObject({ kind: 'node', dock: { canvasId: 'C' } })
  })

  it('a canvas tab refuses a canvas and a node mini dock', () => {
    const doc = canvasDoc([add('p1', { to: 'window', ...main })])
    scene = renderScene({
      doc,
      stacks: { s1: { x: 0, y: 0, w: 260, h: 600 } },
      layouts: layout(row(stack('s0', 'p1'), stack('s1', 'cv'))),
      canvases: [{ canvasId: 'C', rect: { x: 400, y: 0, w: 600, h: 600 }, miniDocks: true }],
    })
    scene.mouse.downOnTab('cv')
    scene.mouse.dragBy({ x: 30, y: 30 })
    scene.mouse.moveTo({ x: 520, y: 110 })
    expect(scene.drag().target).toBeNull()
    scene.mouse.moveTo({ x: 800, y: 500 })
    expect(scene.drag().target).toBeNull()
    scene.mouse.up()
    expect(placementOf(scene.doc(), 'cv')).toMatchObject({ kind: 'window', windowId: MAIN_WINDOW })
    expect(scene.workspace.layouts.stackOf('cv')).toBe('s1')
  })

  it('a tab dropped on a node tab bar joins the node', () => {
    const doc = canvasDoc([
      add('p1', { to: 'window', ...main }),
      add('p2', { to: 'window', ...main }),
    ])
    scene = renderScene({
      doc,
      stacks: { s0: { x: 0, y: 0, w: 260, h: 600 } },
      layouts: layout(row(stack('s0', 'p1'), stack('s1', 'cv', 'p2'))),
      canvases: [{ canvasId: 'C', rect: { x: 400, y: 0, w: 600, h: 600 }, miniDocks: true }],
    })
    scene.mouse.downOnTab('p2')
    scene.mouse.dragBy({ x: 30, y: 30 })
    // Node N1 sits at canvas (100, 100): screen (500, 100); its tab bar is the top strip.
    scene.mouse.moveTo({ x: 560, y: 110 })
    expect(scene.drag().target).toMatchObject({ kind: 'dock-tab', dock: { canvasId: 'C', nodeId: 'N1' } })
    scene.mouse.up()
    expect(dockPanels(dockOf(scene.doc(), { canvasId: 'C', nodeId: 'N1' }))).toEqual(['n1', 'p2'])
  })
})

describe('new things dragged out of a menu', () => {
  const size = { width: 240, height: 40 }
  function press(drop = vi.fn(), over = vi.fn()) {
    beginDrag({ button: 0, clientX: 900, clientY: 790, currentTarget: null }, { kind: 'new', workspaceId: WS, canvasId: 'C', thing: { label: 'pdf', icon: null, size, drop, over } })
    return { drop, over }
  }

  it('is made where its ghost shows it, at the size and zoom of the canvas', () => {
    scene = renderScene({ doc: canvasDoc(), canvases: [canvasAt({ zoom: 0.5 })] })
    const host = document.createElement('div')
    document.body.append(host)
    const root = createRoot(host)
    act(() => root.render(<DragOverlay />))
    const { drop, over } = press()
    scene.mouse.moveTo({ x: 600, y: 400 })
    const ghost = document.querySelector<HTMLElement>('[data-drag-overlay-ghost]')!
    expect([ghost.style.left, ghost.style.top, ghost.style.width, ghost.style.height]).toEqual(['540px', '390px', '120px', '20px'])
    expect(ghost.textContent).toBe('pdf')
    const at = { canvasId: 'C', origin: { x: 1080, y: 780 }, client: { x: 600, y: 400 } }
    expect(over).toHaveBeenLastCalledWith(at)
    scene.mouse.up()
    expect(drop).toHaveBeenCalledExactlyOnceWith(at)
    expect(over).toHaveBeenLastCalledWith(null)
    act(() => root.unmount())
    host.remove()
  })

  it('makes nothing off a canvas, after Escape, or for a press that never moved', () => {
    scene = renderScene({ doc: canvasDoc(), canvases: [canvasAt()] })
    const { drop } = press()
    scene.mouse.moveTo({ x: 1200, y: 400 })
    scene.mouse.up()
    press(drop)
    scene.mouse.moveTo({ x: 600, y: 400 })
    scene.mouse.escape()
    press(drop)
    scene.mouse.up()
    expect(drop).not.toHaveBeenCalled()
  })
})
