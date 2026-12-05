import React, { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { clientStateFor, documentStoreFor } from '@client/document'
import { createCanvasView, type CanvasViewStore } from '../../client/layout/canvas/store'
import { openTestDocument, testRelationHost } from '../../client/layout/canvas/testing'
import { panelConnectionAnchor } from '@workspace/canvas/contract'
import { MAIN_WINDOW, createDocument, type PanelRecord, type PanelType, type WorkspaceDocument } from '@workspace/document/contract'
import { RelationCanvasProvider, type RelationPanelKind } from './host'
import { PanelRelationHandle } from './PanelRelationHandle'
import { installRelationUiHost } from './host'
import { installRelationUiPort } from './port'
import { panelDefinition } from '@panels/definitions'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const definition = (type: PanelType, label: string, width: number, height: number, canLiveOnCanvas = true) =>
  ({ type, label, icon: 'grid', defaultSize: { width, height }, canLiveOnCanvas, relation: panelDefinition(type)?.relation }) satisfies RelationPanelKind

const DEFINITIONS = [
  definition('editor', 'Files', 600, 500),
  definition('terminal', 'Terminal', 640, 400),
  definition('browser', 'Browser', 800, 600),
  definition('canvas', 'Canvas', 800, 600, false),
  { ...definition('surface', 'Open a surface', 540, 500), placeholder: true },
]

let container: HTMLDivElement
let root: Root
let detach: (() => void) | null = null
let view: CanvasViewStore | null = null

function openDocument(panels: PanelRecord[], nodes: WorkspaceDocument['canvases'][string]['nodes'] = {}): void {
  const canvas: PanelRecord = { id: 'canvas', type: 'canvas', title: 'Canvas', canvasId: 'c', fields: {} }
  detach = openTestDocument('ws', {
    ...createDocument(),
    panels: Object.fromEntries([canvas, ...panels].map((p) => [p.id, p])),
    windows: { [MAIN_WINDOW]: { id: MAIN_WINDOW, kind: 'main', dock: { kind: 'stack', id: 'main', panels: ['canvas'] } } },
    canvases: { c: { id: 'c', nodes } },
  })
}

const rect = (left: number, top: number, width: number, height: number) => () => ({
  left, top, right: left + width, bottom: top + height, width, height, x: left, y: top, toJSON: () => ({}),
}) as DOMRect

beforeEach(() => {
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
  testRelationHost({
    definitions: DEFINITIONS,
    createPanel: (workspaceId, type, { at }) => {
      const id = `${type}-new`
      const result = documentStoreFor(workspaceId)!.propose({
        kind: 'addPanel',
        record: { id, type: type as PanelType, title: type, fields: {} },
        at,
      })
      return result.ok ? id : null
    },
  })
})

afterEach(() => {
  act(() => root.unmount())
  container.remove()
  document.querySelector('[data-test-target]')?.remove()
  view?.getState().dispose()
  view = null
  detach?.()
  detach = null
  installRelationUiHost(null)
  installRelationUiPort(null)
})

describe('PanelRelationHandle', () => {
  it('renders one grip, only on a canvas', () => {
    openDocument([{ id: 'source', type: 'terminal', title: 'Terminal', fields: {} }])
    act(() => root.render(<PanelRelationHandle workspaceId="ws" sourcePanelId="source" />))
    expect(container.querySelectorAll('[data-panel-connection-handle]')).toHaveLength(0)
    view = createCanvasView({ workspaceId: 'ws', canvasId: 'c', document: documentStoreFor('ws')!, clientState: clientStateFor('ws'), animate: false })
    act(() => root.render(
      <RelationCanvasProvider canvas={view!}>
        <PanelRelationHandle workspaceId="ws" sourcePanelId="source" />
      </RelationCanvasProvider>,
    ))
    expect(container.querySelectorAll('[data-panel-connection-handle]')).toHaveLength(1)
  })

  it('connects to the panel it is dropped on, on the sides that face each other', async () => {
    openDocument([
      { id: 'source', type: 'terminal', title: 'Terminal', fields: {} },
      { id: 'browser', type: 'browser', title: 'Browser', fields: {} },
    ])
    view = createCanvasView({ workspaceId: 'ws', canvasId: 'c', document: documentStoreFor('ws')!, clientState: clientStateFor('ws'), animate: false })
    const showMenu = vi.fn(async () => null)
    installRelationUiPort({ showMenu })
    const sourceNode = document.createElement('div')
    sourceNode.dataset.nodeId = 'source-node'
    sourceNode.getBoundingClientRect = rect(0, 100, 200, 200)
    sourceNode.appendChild(container)
    document.body.appendChild(sourceNode)
    const target = document.createElement('div')
    target.dataset.testTarget = 'true'
    target.dataset.nodeId = 'browser-node'
    target.dataset.activePanelId = 'browser'
    target.getBoundingClientRect = rect(300, 100, 400, 400)
    document.body.appendChild(target)

    act(() => root.render(
      <RelationCanvasProvider canvas={view!}>
        <PanelRelationHandle workspaceId="ws" sourcePanelId="source" />
      </RelationCanvasProvider>,
    ))
    const grip = container.querySelector<HTMLElement>('[data-panel-connection-handle]')!
    act(() => grip.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0, clientX: 150, clientY: 110 })))
    const overlay = document.body.querySelector<HTMLElement>('[data-panel-connection-drag]')!
    act(() => overlay.dispatchEvent(new MouseEvent('pointermove', { bubbles: true, clientX: 400, clientY: 300 })))
    expect(document.body.querySelector('[data-panel-connection-target="browser"]')).not.toBeNull()
    await act(async () => {
      overlay.dispatchEvent(new MouseEvent('pointerup', { bubbles: true, clientX: 400, clientY: 300 }))
    })

    const relations = Object.values(documentStoreFor('ws')!.getSnapshot().relations)
    expect(relations).toEqual([
      expect.objectContaining({ fromPanelId: 'source', toPanelId: 'browser', fromSide: 'right', toSide: 'left' }),
    ])
    expect(showMenu).not.toHaveBeenCalled()
    sourceNode.remove()
  })

  it('picks an existing panel from a menu on a click', async () => {
    openDocument([{ id: 'source', type: 'terminal', title: 'Terminal', fields: {} }])
    view = createCanvasView({ workspaceId: 'ws', canvasId: 'c', document: documentStoreFor('ws')!, clientState: clientStateFor('ws'), animate: false })
    const showMenu = vi.fn(async () => null)
    installRelationUiPort({ showMenu })
    act(() => root.render(
      <RelationCanvasProvider canvas={view!}>
        <PanelRelationHandle workspaceId="ws" sourcePanelId="source" />
      </RelationCanvasProvider>,
    ))
    const grip = container.querySelector<HTMLElement>('[data-panel-connection-handle]')!
    act(() => grip.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0, clientX: 10, clientY: 10 })))
    await act(async () => {
      document.body.querySelector<HTMLElement>('[data-panel-connection-drag]')!
        .dispatchEvent(new MouseEvent('pointerup', { bubbles: true, clientX: 11, clientY: 10 }))
    })
    expect(showMenu).toHaveBeenCalledWith([{ label: 'No panels available to connect', enabled: false }])
  })

  it('opens a linked surface where the drag stopped, whose link follows the picked type', async () => {
    openDocument(
      [{ id: 'source', type: 'terminal', title: 'Terminal', fields: {} }],
      { sourceNode: { id: 'sourceNode', rect: { origin: { x: 0, y: 0 }, size: { width: 100, height: 100 } }, dock: { kind: 'stack', id: 's', panels: ['source'] } } },
    )
    view = createCanvasView({ workspaceId: 'ws', canvasId: 'c', document: documentStoreFor('ws')!, clientState: clientStateFor('ws'), animate: false })
    view.setState({ zoomLevel: 2, viewportOffset: { x: 20, y: 40 }, containerSize: { width: 800, height: 600 } })
    const canvas = document.createElement('div')
    canvas.dataset.canvasContainer = ''
    canvas.dataset.canvasPanelId = 'canvas'
    canvas.getBoundingClientRect = rect(100, 50, 1200, 600)
    canvas.appendChild(container)
    document.body.append(canvas)

    act(() => root.render(
      <RelationCanvasProvider canvas={view!}>
        <PanelRelationHandle workspaceId="ws" sourcePanelId="source" />
      </RelationCanvasProvider>,
    ))
    const sourceNode = document.createElement('div')
    sourceNode.dataset.nodeId = 'sourceNode'
    sourceNode.getBoundingClientRect = rect(100 + 20, 50 + 40, 200, 200)
    canvas.appendChild(sourceNode)
    sourceNode.appendChild(container)
    const source = container.querySelector<HTMLElement>('[data-panel-connection-handle]')!
    act(() => source.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0, clientX: 150, clientY: 100 })))
    const overlay = document.body.querySelector<HTMLElement>('[data-panel-connection-drag]')!
    act(() => overlay.dispatchEvent(new MouseEvent('pointermove', { bubbles: true, clientX: 1000, clientY: 350 })))
    await act(async () => {
      overlay.dispatchEvent(new MouseEvent('pointerup', { bubbles: true, clientX: 1000, clientY: 350 }))
    })

    const doc = documentStoreFor('ws')!.getSnapshot()
    const relations = Object.values(doc.relations)
    expect(relations).toEqual([
      expect.objectContaining({ fromPanelId: 'source', toPanelId: 'surface-new', fromSide: 'right', toSide: 'left' }),
    ])
    const surfaceNodeId = view.getState().nodeForPanel('surface-new')!
    const surfaceNode = view.getState().nodes[surfaceNodeId]!
    expect(surfaceNode.origin).toEqual({ x: 440, y: -120 })
    expect(panelConnectionAnchor(surfaceNode.rect, relations[0].toSide!)).toEqual({ x: 440, y: 130 })
    expect(view.getState().selection).toEqual([surfaceNodeId])

    // Picking Browser in the surface replaces it in place; the same connection remains.
    const store = documentStoreFor('ws')!
    const before = store.getSnapshot().panels['surface-new']
    expect(store.propose({ kind: 'replacePanel', record: { ...before, type: 'browser', title: 'Browser' } }).ok).toBe(true)
    expect(Object.values(store.getSnapshot().relations)).toEqual(relations)

    canvas.remove()
  })
})
