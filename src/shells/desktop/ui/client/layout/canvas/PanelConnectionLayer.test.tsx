import React, { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { clientStateFor, documentStoreFor } from '@client/document'
import { MAIN_WINDOW, createDocument, panelEnd, type PanelRecord, type WorkspaceDocument } from '@workspace/document/contract'
import { connect, installRelationUiPort } from '../../../workspace/relations'
import { openTestDocument, testRelationHost } from './testing'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { createCanvasView, type CanvasViewStore } from './store'
import { installCanvasDrag, type CanvasDragState } from './ports'
import { CanvasViewProvider } from './context'
import { useItemGesture } from './items/gesture'
import { PanelConnectionLayer } from './PanelConnectionLayer'
import { useDragStore } from '../drag'
import { INITIAL_DRAG_STATE } from '../drag/types'
;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const WS = 'ws-connections'
let container: HTMLDivElement
let root: Root
let detach: () => void
let store: CanvasViewStore | null = null

const panel = (id: string, type: PanelRecord['type'], fields: PanelRecord['fields'] = {}): PanelRecord =>
  ({ id, type, title: id[0].toUpperCase() + id.slice(1), fields })

function docWith(panels: PanelRecord[], nodes: WorkspaceDocument['canvases'][string]['nodes'], relations: WorkspaceDocument['relations'] = {}): WorkspaceDocument {
  const doc = createDocument()
  const canvas: PanelRecord = { id: 'canvas', type: 'canvas', title: 'Canvas', canvasId: 'c', fields: {} }
  return {
    ...doc,
    panels: Object.fromEntries([canvas, ...panels].map((p) => [p.id, p])),
    windows: { [MAIN_WINDOW]: { id: MAIN_WINDOW, kind: 'main', panels: ['canvas'] } },
    canvases: { c: { id: 'c', nodes, areas: {}, notes: {}, skills: {} } },
    relations,
  }
}

function standardDocument(): WorkspaceDocument {
  return docWith(
    [
      panel('agent', 'terminal'),
      panel('worker', 'terminal'),
      panel('browser', 'browser'),
    ],
    {
      source: { id: 'source', rect: { origin: { x: 0, y: 0 }, size: { width: 200, height: 120 } }, dock: { kind: 'stack', id: 'source-tabs', panels: ['agent'] } },
      target: { id: 'target', rect: { origin: { x: 400, y: 0 }, size: { width: 200, height: 120 } }, dock: { kind: 'stack', id: 'target-tabs', panels: ['worker', 'browser'] } },
    },
  )
}

let settings: ReturnType<typeof testRelationHost>

function open(doc: WorkspaceDocument, browserActive = true, selected: string[] = ['source']): CanvasViewStore {
  detach = openTestDocument(WS, doc)
  if (browserActive) clientStateFor(WS)!.setActiveTab('target-tabs', 'browser')
  store = createCanvasView({ workspaceId: WS, canvasId: 'c', document: documentStoreFor(WS)!, clientState: clientStateFor(WS), animate: false })
  store.setState({ selection: selected })
  return store
}

function render(view: CanvasViewStore) {
  act(() => root.render(<CanvasViewProvider store={view}><PanelConnectionLayer workspaceId={WS} canvasId="c" /></CanvasViewProvider>))
}

const line = () => container.querySelector('[data-panel-connection-hit]')!
const mark = () => container.querySelector<HTMLElement>('[data-panel-relation-mark]')
const relations = () => Object.values(documentStoreFor(WS)!.getSnapshot().relations)

beforeEach(() => {
  settings = testRelationHost({ definitions: [...PANEL_DEFINITIONS] })
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
})

afterEach(() => {
  act(() => root.unmount())
  container.remove()
  installCanvasDrag(null)
  installRelationUiPort(null)
  settings.uninstall()
  store?.getState().dispose()
  store = null
  detach()
})

describe('PanelConnectionLayer', () => {
  it('draws only declared relations', () => {
    render(open(standardDocument()))
    expect(container.querySelector('[data-panel-connection]')).toBeNull()
  })

  it('renders a user-declared relation with a way to remove it', () => {
    const view = open(standardDocument())
    connect(WS, panelEnd('agent'), panelEnd('browser'))
    render(view)
    const path = container.querySelector('[data-panel-connection="relation"]')
    expect(path).not.toBeNull()
    expect(path?.classList.contains('cate-panel-connection')).toBe(true)
    expect(path?.classList.contains('cate-panel-connection-active')).toBe(false)
    expect(mark()).not.toBeNull()
  })

  it('moves connections with the drag ghost and hides them away from the canvas', () => {
    let state: CanvasDragState = { dragging: false, ghosted: {} }
    const listeners = new Set<() => void>()
    const setDrag = (next: CanvasDragState) => { state = next; for (const l of [...listeners]) l() }
    installCanvasDrag({
      getState: () => state,
      subscribe: (l) => { listeners.add(l); return () => { listeners.delete(l) } },
      beginNodeDrag: () => {},
      beginTabDrag: () => {},
      wasDragged: () => false,
    })
    const view = open(standardDocument())
    connect(WS, panelEnd('agent'), panelEnd('browser'))
    render(view)
    const initialPath = container.querySelector('[data-panel-connection="relation"]')?.getAttribute('d')

    act(() => setDrag({ dragging: true, ghosted: { source: { x: 120, y: 180 } } }))
    expect(container.querySelector('[data-panel-connection="relation"]')?.getAttribute('d')).not.toBe(initialPath)

    act(() => setDrag({ dragging: true, ghosted: { source: null } }))
    expect(container.querySelector('[data-panel-connection="relation"]')).toBeNull()

    act(() => setDrag({ dragging: true, ghosted: { source: { x: 160, y: 220 } } }))
    expect(container.querySelector('[data-panel-connection="relation"]')).not.toBeNull()
  })

  it('moves the connections of every node in a group drag, not just the anchor', () => {
    // Regression: only the anchor's connections followed the ghost. Here the
    // anchor is an unrelated node, so only the members carry the relation.
    // Real drag store through the real port.
    const base = standardDocument()
    const doc = docWith(
      [...Object.values(base.panels).filter((p) => p.id !== 'canvas'), panel('notes', 'terminal')],
      { ...base.canvases.c.nodes, anchor: { id: 'anchor', rect: { origin: { x: 0, y: 300 }, size: { width: 200, height: 120 } }, dock: { kind: 'stack', id: 'anchor-tabs', panels: ['notes'] } } },
    )
    const view = open(doc)
    connect(WS, panelEnd('agent'), panelEnd('browser'))
    render(view)
    const path = () => container.querySelector('[data-panel-connection="relation"]')?.getAttribute('d') ?? null
    const initialPath = path()
    expect(initialPath).not.toBeNull()

    const source = {
      workspaceId: WS,
      panelId: 'notes',
      origin: {
        kind: 'canvas-node' as const, canvasId: 'c', nodeId: 'anchor', startOrigin: { x: 0, y: 300 },
        members: [{ nodeId: 'source', startOrigin: { x: 0, y: 0 } }, { nodeId: 'target', startOrigin: { x: 400, y: 0 } }],
      },
    }
    try {
      act(() => useDragStore.getState().applyDragState({
        ...INITIAL_DRAG_STATE, isDragging: true, source,
        target: { kind: 'canvas-reposition', workspaceId: WS, canvasId: 'c', nodeId: 'anchor', origin: { x: 100, y: 350 }, zoom: 1 },
      }))
      const moved = path()
      expect(moved).not.toBeNull()
      expect(moved).not.toBe(initialPath)

      act(() => useDragStore.getState().applyDragState({ ...INITIAL_DRAG_STATE, isDragging: true, source, target: null }))
      expect(path()).toBeNull()
    } finally {
      act(() => useDragStore.getState().applyDragState(INITIAL_DRAG_STATE))
    }
    expect(path()).toBe(initialPath)
  })

  it('hides relations when disabled', () => {
    const view = open(standardDocument(), false)
    connect(WS, panelEnd('agent'), panelEnd('worker'))
    settings.setEnabled(false)
    render(view)
    expect(container.querySelector('[data-panel-connection="relation"]')).toBeNull()
    expect(mark()).toBeNull()
    expect(container.querySelector('[data-panel-connection]')).toBeNull()
  })

  it('points each connection at its target with an arrowhead on the target\'s edge', () => {
    const doc = docWith(
      [panel('a', 'terminal'), panel('b', 'browser')],
      {
        a: { id: 'a', rect: { origin: { x: 0, y: 0 }, size: { width: 180, height: 100 } }, dock: { kind: 'stack' as const, id: 'a-tabs', panels: ['a'] } },
        b: { id: 'b', rect: { origin: { x: 400, y: 0 }, size: { width: 180, height: 100 } }, dock: { kind: 'stack' as const, id: 'b-tabs', panels: ['b'] } },
      },
      { r: { id: 'r', from: { kind: 'panel', id: 'a' }, to: { kind: 'panel', id: 'b' } } },
    )
    render(open(doc, false, ['a', 'b']))
    const arrow = container.querySelector('[data-panel-connection-arrow="r"]')
    // The tip sits on b's left edge; the back corners lie outside it.
    expect(arrow?.getAttribute('points')).toBe('400,50 392,46 392,54')
  })

  it('shows its X on the line where the pointer is', () => {
    const view = open(standardDocument(), true, [])
    connect(WS, panelEnd('agent'), panelEnd('browser'))
    render(view)
    expect(mark()!.classList.contains('opacity-0')).toBe(true)
    // The line runs straight from (200, 60) to (400, 60).
    act(() => line().dispatchEvent(new MouseEvent('mousemove', { bubbles: true, clientX: 250, clientY: 66 })))
    expect(mark()!.classList.contains('opacity-100')).toBe(true)
    expect(parseFloat(mark()!.style.left)).toBeCloseTo(250)
    expect(parseFloat(mark()!.style.top)).toBeCloseTo(60)
    act(() => line().dispatchEvent(new MouseEvent('mouseout', { bubbles: true, relatedTarget: document.body })))
    expect(mark()!.classList.contains('opacity-0')).toBe(true)
  })

  it('draws idle lines neutral and marks the ends of a lit connection as connected', () => {
    const view = open(standardDocument(), true, [])
    connect(WS, panelEnd('agent'), panelEnd('browser'))
    render(view)
    expect(container.querySelector('[data-panel-connection="relation"]')!.getAttribute('stroke')).toBe('var(--text-muted)')
    expect(view.getState().emphasis.connections).toBeUndefined()
    act(() => view.setState({ selection: ['source'] }))
    expect(container.querySelector('[data-panel-connection="relation"]')!.getAttribute('stroke')).toBe('var(--focus-blue)')
    // The panel it leads to; the selected one shows its own selection outline (emphasis.ts).
    expect(view.getState().emphasis.connections).toEqual({ kind: 'connected', nodeIds: ['target'] })
    act(() => view.setState({ selection: [] }))
    expect(view.getState().emphasis.connections).toBeUndefined()
  })

  it('lights up what flows to and from a selected panel, and a hovered curve alone', () => {
    const ids = ['e1', 't1', 't2', 'e2']
    const doc = docWith(
      ids.map((id) => panel(id, id[0] === 't' ? 'terminal' : 'editor')),
      Object.fromEntries(ids.map((id, index) => [id, {
        id,
        rect: { origin: { x: index * 240, y: 0 }, size: { width: 180, height: 100 } },
        dock: { kind: 'stack' as const, id: `${id}-tabs`, panels: [id] },
      }])),
      Object.fromEntries([['e1', 't1'], ['t1', 't2'], ['e2', 't2']].map(([from, to]) =>
        [`${from}-${to}`, { id: `${from}-${to}`, from: panelEnd(from), to: panelEnd(to) }])),
    )
    const view = open(doc, false, ['t1'])
    render(view)
    const lit = () => [...container.querySelectorAll('[data-panel-connection="relation"]')]
      .filter((line) => line.getAttribute('stroke') === 'var(--focus-blue)')
      .map((line) => line.getAttribute('data-panel-relation-id'))
      .sort()
    expect(lit()).toEqual(['e1-t1', 't1-t2'])
    expect(view.getState().emphasis.connections).toEqual({ kind: 'connected', nodeIds: ['e1', 't2'] })

    act(() => view.setState({ selection: [] }))
    const hit = container.querySelector('[data-panel-connection-hit="e2-t2"]')!
    act(() => hit.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })))
    expect(lit()).toEqual(['e2-t2'])
    expect(view.getState().emphasis.connections).toEqual({ kind: 'connected', nodeIds: ['e2', 't2'] })
  })

  it('draws notes and area ports, following a moving note', () => {
    const doc = docWith([panel('t', 'terminal')], {
      t: { id: 't', rect: { origin: { x: 500, y: 0 }, size: { width: 100, height: 100 } }, dock: { kind: 'stack', id: 't-tabs', panels: ['t'] } },
    }, {
      a: { id: 'a', from: { kind: 'note', id: 'n' }, to: { kind: 'area', id: 'ar', port: 'in' } },
      b: { id: 'b', from: { kind: 'area', id: 'ar', port: 'in' }, to: panelEnd('t') },
    })
    doc.canvases.c.areas.ar = { id: 'ar', title: '', rect: { origin: { x: 300, y: -50 }, size: { width: 400, height: 200 } } }
    doc.canvases.c.notes.n = { id: 'n', text: 'x', rect: { origin: { x: 0, y: 0 }, size: { width: 100, height: 100 } } }
    render(open(doc, false, []))
    const path = (id: string) => container.querySelector(`[data-panel-relation-id="${id}"]`)!.getAttribute('d')!
    expect(container.querySelector('[data-panel-connection-arrow="a"]')!.getAttribute('points')).toContain('300,50 ')
    expect(path('b')).toMatch(/^M 300 50 /)
    const before = path('a')
    act(() => useItemGesture.setState({ moving: { canvasId: 'c', items: new Set(['note:n']), dx: 0, dy: 80 } }))
    expect(path('a')).not.toBe(before)
    act(() => useItemGesture.setState({ moving: null }))
    expect(path('a')).toBe(before)
  })

  it('bends a line dragged anywhere on it, zoom-aware, sending one op', () => {
    const view = open(standardDocument())
    connect(WS, panelEnd('agent'), panelEnd('browser'))
    act(() => view.getState().setZoom(2))
    render(view)
    const propose = vi.spyOn(documentStoreFor(WS)!, 'propose')
    const before = line().getAttribute('d')
    act(() => line().dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0, clientX: 500, clientY: 120 })))
    act(() => window.dispatchEvent(new MouseEvent('pointermove', { bubbles: true, clientX: 520, clientY: 130 })))
    act(() => window.dispatchEvent(new MouseEvent('pointermove', { bubbles: true, clientX: 540, clientY: 140 })))
    expect(propose).not.toHaveBeenCalled()
    expect(line().getAttribute('d')).not.toBe(before)
    act(() => window.dispatchEvent(new MouseEvent('pointerup', { bubbles: true })))
    expect(propose).toHaveBeenCalledTimes(1)
    expect(relations()[0].waypoint).toEqual({ x: 320, y: 70 })
  })

  it('removes a connection clicked anywhere on its line, or with the keyboard, without asking', () => {
    const view = open(standardDocument())
    const showMenu = vi.fn(async () => null)
    installRelationUiPort({ showMenu })
    render(view)
    act(() => { connect(WS, panelEnd('agent'), panelEnd('browser')) })
    act(() => line().dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0, clientX: 230, clientY: 60 })))
    act(() => window.dispatchEvent(new MouseEvent('pointerup', { bubbles: true, clientX: 230, clientY: 60 })))
    expect(relations()).toEqual([])
    act(() => { connect(WS, panelEnd('agent'), panelEnd('browser')) })
    act(() => mark()!.click())
    expect(relations()).toEqual([])
    expect(showMenu).not.toHaveBeenCalled()
  })

  it('renders relations only while both addressed panels are visible', () => {
    const view = open(standardDocument(), false)
    connect(WS, panelEnd('agent'), panelEnd('browser'))
    render(view)
    expect(container.querySelector('[data-panel-connection="relation"]')).toBeNull()
    expect(mark()).toBeNull()
    act(() => clientStateFor(WS)!.setActiveTab('target-tabs', 'browser'))
    expect(container.querySelector('[data-panel-connection="relation"]')).not.toBeNull()
    expect(mark()).not.toBeNull()
  })
})
