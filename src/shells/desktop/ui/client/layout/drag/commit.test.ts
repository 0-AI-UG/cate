import { beforeAll, describe, expect, it } from 'vitest'
import {
  MAIN_WINDOW,
  applyOp,
  dockOf,
  dockPanels,
  placementOf,
  type DockNode,
  type DockRef,
  type WorkspaceDocument,
} from '@workspace/document/contract'
import { registerPanelDefinitions } from '@client/host'
import { add, buildDocument, testPanelDefinitions } from '../../../../../../test/clientWorkspace'
import { detachBounds, dropChanges, type DropResult } from './commit'
import type { DragPanel, DragSource, DropTarget } from './types'

beforeAll(() => registerPanelDefinitions(testPanelDefinitions()))

const main = { windowId: MAIN_WINDOW }
const rect = (x: number, y: number) => ({ origin: { x, y }, size: { width: 400, height: 300 } })

/** main: [cv, p1, p2, p3]; canvas C: N1(a), N2(b, c); detached w1(w). */
function fixture(): WorkspaceDocument {
  return buildDocument([
    add('cv', { to: 'window', ...main }, 'canvas', { canvasId: 'C' }),
    add('p1', { to: 'window', ...main }),
    add('p2', { to: 'window', ...main }),
    add('p3', { to: 'window', ...main }),
    add('a', { to: 'canvas', canvasId: 'C', nodeId: 'N1', stackId: 'ns1', rect: rect(0, 0) }),
    add('b', { to: 'canvas', canvasId: 'C', nodeId: 'N2', stackId: 'ns2', rect: rect(500, 0) }),
    add('c', { to: 'stack', dock: { canvasId: 'C', nodeId: 'N2' }, stackId: 'ns2' }),
    add('w', { to: 'window', windowId: 'w1' }),
  ])
}

/** This client's main window layout: sp[s1(cv, p1, p2), s2(p3)]. */
const MAIN_LAYOUT: DockNode = {
  kind: 'split', id: 'sp', direction: 'horizontal', ratios: [0.5, 0.5],
  children: [{ kind: 'stack', id: 's1', panels: ['cv', 'p1', 'p2'] }, { kind: 'stack', id: 's2', panels: ['p3'] }],
}

let ids = 0
const ctx = { newId: () => `id${++ids}`, layoutOf: (windowId: string) => (windowId === MAIN_WINDOW ? MAIN_LAYOUT : null) }
let counter = 0
function run(doc: WorkspaceDocument, drop: DropResult | null): WorkspaceDocument {
  expect(drop).not.toBeNull()
  const op = { kind: 'batch', changes: drop!.changes, opId: { clientId: 't', counter: ++counter } } as Parameters<typeof applyOp>[1]
  const result = applyOp(doc, op)
  expect(result.error).toBeUndefined()
  return result.doc
}

const panel = (doc: WorkspaceDocument, id: string): DragPanel => ({ id, type: doc.panels[id].type, title: id })
const tab = (stackId: string, panelId: string, dock: DockRef = main): DragSource => ({
  workspaceId: 'ws', panelId, origin: { kind: 'dock-tab', dock, stackId },
})
const nodeSource = (nodeId: string, panelId: string, extra: object = {}): DragSource => ({
  workspaceId: 'ws', panelId, origin: { kind: 'canvas-node', canvasId: 'C', nodeId, ...extra },
})

describe('window tab drops: layout edits, no document op', () => {
  it('a stack tab bar of the same window: a spot in that stack', () => {
    const doc = fixture()
    expect(dropChanges(doc, tab('s1', 'p1'), { kind: 'dock-tab', workspaceId: 'ws', dock: main, stackId: 's1' }, panel(doc, 'p1'), ctx))
      .toEqual({ changes: [], layout: { windowId: MAIN_WINDOW, spot: { to: 'stack', stackId: 's1' } } })
    expect(dropChanges(doc, tab('s1', 'p1'), { kind: 'dock-tab', workspaceId: 'ws', dock: main, stackId: 's2' }, panel(doc, 'p1'), ctx))
      .toEqual({ changes: [], layout: { windowId: MAIN_WINDOW, spot: { to: 'stack', stackId: 's2' } } })
  })

  it('a lone tab dropped on its own tab bar is a no-op', () => {
    const doc = fixture()
    expect(dropChanges(doc, tab('s2', 'p3'), { kind: 'dock-tab', workspaceId: 'ws', dock: main, stackId: 's2' }, panel(doc, 'p3'), ctx)).toBeNull()
  })

  it('a stack edge: a split spot beside that stack', () => {
    const doc = fixture()
    expect(dropChanges(doc, tab('s1', 'p2'), { kind: 'dock-split', workspaceId: 'ws', dock: main, stackId: 's2', edge: 'left' }, panel(doc, 'p2'), ctx))
      .toEqual({ changes: [], layout: { windowId: MAIN_WINDOW, spot: { to: 'split', beside: 's2', side: 'left' } } })
  })

  it('a window edge strip splits the whole layout; the whole dock means its first stack', () => {
    const doc = fixture()
    expect(dropChanges(doc, tab('s1', 'p1'), { kind: 'dock-zone', workspaceId: 'ws', dock: main, edge: 'bottom' }, panel(doc, 'p1'), ctx)?.layout)
      .toEqual({ windowId: MAIN_WINDOW, spot: { to: 'split', beside: 'sp', side: 'bottom' } })
    expect(dropChanges(doc, tab('s2', 'p3'), { kind: 'dock-zone', workspaceId: 'ws', dock: main }, panel(doc, 'p3'), ctx)?.layout)
      .toEqual({ windowId: MAIN_WINDOW, spot: { to: 'stack', stackId: 's1' } })
  })

  it('a stack this client does not have refuses the drop', () => {
    const doc = fixture()
    expect(dropChanges(doc, tab('s1', 'p1'), { kind: 'dock-tab', workspaceId: 'ws', dock: main, stackId: 'gone' }, panel(doc, 'p1'), ctx)).toBeNull()
  })
})

describe('drops that change where a panel is', () => {
  it('into another window: one placePanel into its list, plus the spot', () => {
    const doc = fixture()
    const drop = dropChanges(doc, tab('sw', 'w', { windowId: 'w1' }), { kind: 'dock-split', workspaceId: 'ws', dock: main, stackId: 's2', edge: 'right' }, panel(doc, 'w'), ctx)
    expect(drop).toEqual({
      changes: [{ kind: 'placePanel', id: 'w', at: { to: 'window', windowId: MAIN_WINDOW } }],
      layout: { windowId: MAIN_WINDOW, spot: { to: 'split', beside: 's2', side: 'right' } },
    })
    const next = run(doc, drop)
    expect(next.windows.main.panels).toEqual(['cv', 'p1', 'p2', 'p3', 'w'])
    expect(next.windows.w1).toBeUndefined()
  })

  it('into an empty window: the op alone, the panel starts its layout', () => {
    const doc = buildDocument([add('w', { to: 'window', windowId: 'w1' })])
    const drop = dropChanges(doc, tab('sw', 'w', { windowId: 'w1' }), { kind: 'dock-zone', workspaceId: 'ws', dock: main }, panel(doc, 'w'), { ...ctx, layoutOf: () => null })
    expect(drop).toEqual({ changes: [{ kind: 'placePanel', id: 'w', at: { to: 'window', windowId: MAIN_WINDOW } }] })
  })

  it('empty canvas: a new node holding the panel', () => {
    const doc = fixture()
    const target: DropTarget = { kind: 'canvas-add', workspaceId: 'ws', canvasId: 'C', origin: { x: 40, y: 800 }, size: { width: 480, height: 320 }, zoom: 1 }
    const next = run(doc, dropChanges(doc, tab('s1', 'p1'), target, panel(doc, 'p1'), ctx))
    const placement = placementOf(next, 'p1')
    expect(placement).toMatchObject({ kind: 'node', dock: { canvasId: 'C' } })
    const nodeId = placement?.kind === 'node' ? placement.dock.nodeId : ''
    expect(next.canvases.C.nodes[nodeId].rect).toEqual({ origin: { x: 40, y: 800 }, size: { width: 480, height: 320 } })
  })

  it('canvas-node tab bar and edge: a tab or split pane there', () => {
    const doc = fixture()
    const n1 = { canvasId: 'C', nodeId: 'N1' }
    const asTab = run(doc, dropChanges(doc, tab('s1', 'p1'), { kind: 'dock-tab', workspaceId: 'ws', dock: n1, stackId: 'ns1' }, panel(doc, 'p1'), ctx))
    expect(dockPanels(dockOf(asTab, n1))).toEqual(['a', 'p1'])
    const asSplit = run(doc, dropChanges(doc, tab('s1', 'p1'), { kind: 'dock-split', workspaceId: 'ws', dock: n1, stackId: 'ns1', edge: 'right' }, panel(doc, 'p1'), ctx))
    expect(dockOf(asSplit, n1)).toMatchObject({ kind: 'split', direction: 'horizontal' })
  })

  it('a canvas panel never lands on a canvas', () => {
    const doc = fixture()
    const target: DropTarget = { kind: 'canvas-add', workspaceId: 'ws', canvasId: 'C', origin: { x: 0, y: 0 }, size: { width: 1, height: 1 }, zoom: 1 }
    expect(dropChanges(doc, tab('s1', 'cv'), target, panel(doc, 'cv'), ctx)).toBeNull()
  })
})

describe('canvas node drops', () => {
  it('empty area of the same canvas: one setNodeRects keeping size', () => {
    const doc = fixture()
    const drop = dropChanges(doc, nodeSource('N2', 'b'), { kind: 'canvas-reposition', workspaceId: 'ws', canvasId: 'C', nodeId: 'N2', origin: { x: 60, y: 900 }, zoom: 1 }, panel(doc, 'b'), ctx)
    expect(drop).toEqual({ changes: [{ kind: 'setNodeRects', canvasId: 'C', rects: [{ nodeId: 'N2', rect: { origin: { x: 60, y: 900 }, size: { width: 400, height: 300 } } }] }] })
    expect(dockPanels(dockOf(run(doc, drop), { canvasId: 'C', nodeId: 'N2' }))).toEqual(['b', 'c'])
  })

  it('a group moves every member by the anchor delta in the same op', () => {
    const doc = fixture()
    const source = nodeSource('N1', 'a', { startOrigin: { x: 0, y: 0 }, members: [{ nodeId: 'N2', startOrigin: { x: 500, y: 0 } }] })
    const next = run(doc, dropChanges(doc, source, { kind: 'canvas-reposition', workspaceId: 'ws', canvasId: 'C', nodeId: 'N1', origin: { x: 20, y: 40 }, zoom: 1 }, panel(doc, 'a'), ctx))
    expect(next.canvases.C.nodes.N1.rect.origin).toEqual({ x: 20, y: 40 })
    expect(next.canvases.C.nodes.N2.rect.origin).toEqual({ x: 520, y: 40 })
  })

  it('another node tab bar: merges as a tab and removes the emptied node', () => {
    const doc = fixture()
    const next = run(doc, dropChanges(doc, nodeSource('N1', 'a'), { kind: 'dock-tab', workspaceId: 'ws', dock: { canvasId: 'C', nodeId: 'N2' }, stackId: 'ns2' }, panel(doc, 'a'), ctx))
    expect(next.canvases.C.nodes.N1).toBeUndefined()
    expect(dockPanels(dockOf(next, { canvasId: 'C', nodeId: 'N2' }))).toEqual(['b', 'c', 'a'])
  })

  it('main dock tab bar and edge: into the main window, where it was dropped on this client', () => {
    const doc = fixture()
    const asTab = dropChanges(doc, nodeSource('N1', 'a'), { kind: 'dock-tab', workspaceId: 'ws', dock: main, stackId: 's2' }, panel(doc, 'a'), ctx)
    expect(asTab?.layout).toEqual({ windowId: MAIN_WINDOW, spot: { to: 'stack', stackId: 's2' } })
    expect(placementOf(run(doc, asTab), 'a')).toMatchObject({ kind: 'window', windowId: MAIN_WINDOW })
    const asSplit = dropChanges(doc, nodeSource('N1', 'a'), { kind: 'dock-split', workspaceId: 'ws', dock: main, stackId: 's2', edge: 'top' }, panel(doc, 'a'), ctx)
    expect(asSplit?.layout).toEqual({ windowId: MAIN_WINDOW, spot: { to: 'split', beside: 's2', side: 'top' } })
    expect(placementOf(run(doc, asSplit), 'a')).toMatchObject({ kind: 'window', windowId: MAIN_WINDOW })
  })

  it('outside the window: the new window opens here at the drop point', () => {
    expect(detachBounds({ x: 900, y: 500 }, { x: 12, y: 12 }, { width: 400, height: 300 })).toEqual({ origin: { x: 888, y: 488 }, size: { width: 400, height: 300 } })
  })
})
