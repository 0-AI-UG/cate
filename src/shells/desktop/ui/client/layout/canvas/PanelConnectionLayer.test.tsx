import React, { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { clientStateFor, documentStoreFor } from '@client/document'
import { MAIN_WINDOW, createDocument, type PanelRecord, type WorkspaceDocument } from '@workspace/document/contract'
import { addRelation, installRelationUiPort } from '../../../workspace/relations'
import { openTestDocument, testRelationHost } from './testing'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { createCanvasView, type CanvasViewStore } from './store'
import { installCanvasDrag, type CanvasDragState } from './ports'
import { CanvasViewProvider } from './context'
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
    windows: { [MAIN_WINDOW]: { id: MAIN_WINDOW, kind: 'main', dock: { kind: 'stack', id: 'main', panels: ['canvas'] } } },
    canvases: { c: { id: 'c', nodes, areas: {}, notes: {} } },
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
  act(() => root.render(<CanvasViewProvider store={view}><PanelConnectionLayer workspaceId={WS} /></CanvasViewProvider>))
}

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

  it('renders a user-declared relation with a midpoint control', () => {
    const view = open(standardDocument())
    addRelation(WS, 'agent', 'browser')
    render(view)
    const path = container.querySelector('[data-panel-connection="relation"]')
    expect(path).not.toBeNull()
    expect(path?.classList.contains('cate-panel-connection')).toBe(true)
    expect(path?.classList.contains('cate-panel-connection-active')).toBe(false)
    const zone = container.querySelector('[data-panel-relation-zone]')
    expect(zone?.classList.contains('z-[500]')).toBe(true)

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
    addRelation(WS, 'agent', 'browser')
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
    addRelation(WS, 'agent', 'browser')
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
    addRelation(WS, 'agent', 'worker')
    settings.setEnabled(false)
    render(view)
    expect(container.querySelector('[data-panel-connection="relation"]')).toBeNull()
    expect(container.querySelector('[data-panel-relation-chip]')).toBeNull()
    expect(container.querySelector('[data-panel-connection]')).toBeNull()
  })

  it('uses the same highlight across connectors', () => {
    const ids = ['a', 'b', 'c', 'd', 'e']
    const types = { a: 'terminal', b: 'browser', c: 'terminal', d: 'terminal', e: 'editor' } as const
    const doc = docWith(
      ids.map((id) => panel(id, types[id as keyof typeof types])),
      Object.fromEntries(ids.map((id, index) => [id, {
        id,
        rect: { origin: { x: index * 240, y: index < 3 ? 0 : 240 }, size: { width: 180, height: 100 } },
        dock: { kind: 'stack' as const, id: `${id}-tabs`, panels: [id] },
      }])),
      {
        'flow-one-a': { id: 'flow-one-a', fromPanelId: 'a', toPanelId: 'b' },
        'flow-one-b': { id: 'flow-one-b', fromPanelId: 'b', toPanelId: 'c' },
        'flow-two-a': { id: 'flow-two-a', fromPanelId: 'c', toPanelId: 'e' },
        'flow-three': { id: 'flow-three', fromPanelId: 'd', toPanelId: 'b' },
      },
    )
    render(open(doc, false, ids))
    const lines = [...container.querySelectorAll('[data-panel-connection="relation"]')]
    const arrows = [...container.querySelectorAll('[data-panel-connection-arrow]')]
    expect(lines.map((line) => line.getAttribute('stroke'))).toEqual(Array(4).fill('var(--focus-blue)'))
    expect(arrows.map((arrow) => arrow.getAttribute('fill'))).toEqual(Array(4).fill('var(--focus-blue)'))
  })

  it('points each connection at its target with an arrowhead on the target\'s edge', () => {
    const doc = docWith(
      [panel('a', 'terminal'), panel('b', 'browser')],
      {
        a: { id: 'a', rect: { origin: { x: 0, y: 0 }, size: { width: 180, height: 100 } }, dock: { kind: 'stack' as const, id: 'a-tabs', panels: ['a'] } },
        b: { id: 'b', rect: { origin: { x: 400, y: 0 }, size: { width: 180, height: 100 } }, dock: { kind: 'stack' as const, id: 'b-tabs', panels: ['b'] } },
      },
      { r: { id: 'r', fromPanelId: 'a', toPanelId: 'b' } },
    )
    render(open(doc, false, ['a', 'b']))
    const arrow = container.querySelector('[data-panel-connection-arrow="r"]')
    // The tip sits on b's left edge; the back corners lie outside it.
    expect(arrow?.getAttribute('points')).toBe('400,50 392,46 392,54')
  })

  it('reveals the midpoint X only while the pointer is near it, regardless of selection', () => {
    const view = open(standardDocument(), true, [])
    addRelation(WS, 'agent', 'browser')
    render(view)
    const zone = container.querySelector('[data-panel-relation-zone]')!
    const chip = container.querySelector('[data-panel-relation-chip]')!
    expect(zone.classList.contains('group')).toBe(true)
    expect(chip.classList.contains('opacity-0')).toBe(true)
    expect(chip.classList.contains('group-hover:opacity-100')).toBe(true)
  })

  it('draws idle lines neutral and marks the ends of a lit connection as connected', () => {
    const view = open(standardDocument(), true, [])
    addRelation(WS, 'agent', 'browser')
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

  it('lights up a selected panel\'s relation graph up to the next terminal, and a hovered curve alone', () => {
    // t1 -> b -> e -> t2 -> x, and an incoming e2 -> t1.
    const ids = ['t1', 'b', 'e', 't2', 'x', 'e2']
    const types = { t1: 'terminal', b: 'browser', e: 'editor', t2: 'terminal', x: 'editor', e2: 'editor' } as const
    const doc = docWith(
      ids.map((id) => panel(id, types[id as keyof typeof types])),
      Object.fromEntries(ids.map((id, index) => [id, {
        id,
        rect: { origin: { x: index * 240, y: 0 }, size: { width: 180, height: 100 } },
        dock: { kind: 'stack' as const, id: `${id}-tabs`, panels: [id] },
      }])),
      Object.fromEntries([['t1', 'b'], ['b', 'e'], ['e', 't2'], ['t2', 'x'], ['e2', 't1']].map(([from, to]) =>
        [`${from}-${to}`, { id: `${from}-${to}`, fromPanelId: from, toPanelId: to }])),
    )
    const view = open(doc, false, ['t1'])
    render(view)
    const lit = () => [...container.querySelectorAll('[data-panel-connection="relation"]')]
      .filter((line) => line.getAttribute('stroke') === 'var(--focus-blue)')
      .map((line) => line.getAttribute('data-panel-relation-id'))
      .sort()
    expect(lit()).toEqual(['b-e', 'e-t2', 't1-b'])
    expect(view.getState().emphasis.connections).toEqual({ kind: 'connected', nodeIds: ['b', 'e', 't2'] })

    act(() => view.setState({ selection: [] }))
    const hit = container.querySelector('[data-panel-connection-hit="t2-x"]')!
    act(() => hit.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })))
    expect(lit()).toEqual(['t2-x'])
    expect(view.getState().emphasis.connections).toEqual({ kind: 'connected', nodeIds: ['t2', 'x'] })
  })

  it('lights up what lies downstream of a selected panel that takes no prompts', () => {
    const doc = docWith(
      [panel('t1', 'terminal'), panel('b', 'browser'), panel('e', 'editor')],
      Object.fromEntries(['t1', 'b', 'e'].map((id, index) => [id, {
        id,
        rect: { origin: { x: index * 240, y: 0 }, size: { width: 180, height: 100 } },
        dock: { kind: 'stack' as const, id: `${id}-tabs`, panels: [id] },
      }])),
      { 't1-b': { id: 't1-b', fromPanelId: 't1', toPanelId: 'b' }, 'b-e': { id: 'b-e', fromPanelId: 'b', toPanelId: 'e' } },
    )
    const view = open(doc, false, ['b'])
    render(view)
    expect(container.querySelector('[data-panel-relation-id="b-e"]')!.getAttribute('stroke')).toBe('var(--focus-blue)')
    expect(container.querySelector('[data-panel-relation-id="t1-b"]')!.getAttribute('stroke')).toBe('var(--text-muted)')
    expect(view.getState().emphasis.connections).toEqual({ kind: 'connected', nodeIds: ['e'] })
  })

  it('drags the relationship chip as a zoom-aware point on the curve, sending one op', () => {
    const view = open(standardDocument())
    addRelation(WS, 'agent', 'browser')
    act(() => view.getState().setZoom(2))
    render(view)
    const propose = vi.spyOn(documentStoreFor(WS)!, 'propose')
    const chip = container.querySelector<HTMLElement>('[data-panel-relation-chip]')!
    act(() => chip.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0, clientX: 600, clientY: 120 })))
    act(() => window.dispatchEvent(new MouseEvent('pointermove', { bubbles: true, clientX: 620, clientY: 130 })))
    act(() => window.dispatchEvent(new MouseEvent('pointermove', { bubbles: true, clientX: 640, clientY: 140 })))
    expect(propose).not.toHaveBeenCalled()
    expect(container.querySelector<HTMLElement>('[data-panel-relation-zone]')!.style.left).toBe('320px')
    act(() => window.dispatchEvent(new MouseEvent('pointerup', { bubbles: true })))
    expect(propose).toHaveBeenCalledTimes(1)
    expect(relations()[0].waypoint).toEqual({ x: 320, y: 70 })
    expect(container.querySelector<HTMLElement>('[data-panel-relation-zone]')!.style.left).toBe('320px')
  })

  it('removes a connection with its X, without asking', () => {
    const view = open(standardDocument())
    addRelation(WS, 'agent', 'browser')
    const showMenu = vi.fn(async () => null)
    installRelationUiPort({ showMenu })
    render(view)
    act(() => container.querySelector<HTMLElement>('[aria-label="Remove connection"]')!.click())
    expect(showMenu).not.toHaveBeenCalled()
    expect(relations()).toEqual([])
  })

  it('renders relations only while both addressed panels are visible', () => {
    const view = open(standardDocument(), false)
    addRelation(WS, 'agent', 'browser')
    render(view)
    expect(container.querySelector('[data-panel-connection="relation"]')).toBeNull()
    expect(container.querySelector('[data-panel-relation-chip]')).toBeNull()
    act(() => clientStateFor(WS)!.setActiveTab('target-tabs', 'browser'))
    expect(container.querySelector('[data-panel-connection="relation"]')).not.toBeNull()
    expect(container.querySelector('[data-panel-relation-chip]')).not.toBeNull()
  })
})
