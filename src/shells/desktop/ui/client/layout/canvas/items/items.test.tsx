import React, { act } from 'react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { installClientUi } from '@kernel/interaction'
import type { ContextMenuItem } from '@kernel/interaction/contract'
import { clientStateFor, documentStoreFor } from '@client/document'
import { createClientIdentity, installClientIdentity } from '@client/connections'
import { applyOp, type DocChange, type WorkspaceDocument } from '@workspace/document/contract'
import { canvasDocument } from '../testing.canvas'
import { openTestDocument } from '../testing'
import { createCanvasView, type CanvasViewStore } from '../store'
import { CanvasViewProvider } from '../context'
import { CANVAS_ITEM_MENU } from '../useCanvasInteraction'
import { AreasLayer } from './AreasLayer'
import { NotesLayer } from './NotesLayer'
import { addCanvasArea, addCanvasNote } from './create'
import { useItemGesture } from './gesture'
;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const WS = 'ws-items'
const C = 'c1'
const rect = (x: number, y: number, w = 100, h = 100) => ({ origin: { x, y }, size: { width: w, height: h } })
let container: HTMLDivElement
let root: Root
let detach: () => void
let view: CanvasViewStore
let menuPick: (items: ContextMenuItem[]) => string | null

function seed(...changes: DocChange[]): WorkspaceDocument {
  let doc = canvasDocument([{ nodeId: 'n1', panelId: 'agent', rect: rect(100, 100) }], C)
  for (const change of changes) {
    const result = applyOp(doc, change)
    if (result.error) throw new Error(result.error.message)
    doc = result.doc
  }
  return doc
}

function mount(doc: WorkspaceDocument): void {
  detach = openTestDocument(WS, doc)
  view = createCanvasView({ workspaceId: WS, canvasId: C, document: documentStoreFor(WS)!, clientState: clientStateFor(WS), animate: false })
  act(() => root.render(
    <CanvasViewProvider store={view}>
      <AreasLayer workspaceId={WS} canvasId={C} />
      <NotesLayer workspaceId={WS} canvasId={C} />
    </CanvasViewProvider>,
  ))
}

const snapshot = () => documentStoreFor(WS)!.getSnapshot().canvases[C]
const q = <T extends Element = HTMLElement>(selector: string) => container.querySelector(selector) as T | null
const pointer = (type: string, target: EventTarget, x: number, y: number) =>
  act(() => { target.dispatchEvent(new MouseEvent(type, { bubbles: true, button: 0, clientX: x, clientY: y })) })

function typeInto(el: HTMLInputElement | HTMLTextAreaElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value')!.set!
  setter.call(el, value)
}

beforeEach(() => {
  menuPick = () => null
  installClientIdentity(createClientIdentity({ device: { name: 'Anna', publicKey: 'FP' }, features: [] }))
  installClientUi({ showContextMenu: async (items: ContextMenuItem[]) => menuPick(items) } as never)
  useItemGesture.setState({ moving: null, resizing: null, editing: null })
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
})

afterEach(() => {
  act(() => root.unmount())
  container.remove()
  detach?.()
  installClientIdentity(null)
})

const area = { id: 'a', rect: rect(0, 0, 800, 600), title: 'API' }
const note = { id: 'n', rect: rect(300, 300, 200, 100), text: 'use pnpm', author: 'Anna' }

it('draws areas and notes with their title, text and author', () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note }))
  expect(q('[data-canvas-area-id="a"]')).not.toBeNull()
  expect(container.textContent).toContain('API')
  expect(q('[data-canvas-note-id="n"]')!.textContent).toContain('use pnpm')
  expect(q('[data-canvas-note-id="n"]')!.textContent).toContain('Anna')
})

it('renames an area inline; Escape keeps the old title', () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }))
  act(() => useItemGesture.getState().setEditing({ kind: 'area', id: 'a' }))
  let input = q<HTMLInputElement>('input')!
  typeInto(input, 'Discarded')
  act(() => { input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })) })
  expect(snapshot().areas.a.title).toBe('API')
  act(() => useItemGesture.getState().setEditing({ kind: 'area', id: 'a' }))
  input = q<HTMLInputElement>('input')!
  typeInto(input, 'Backend')
  act(() => { input.focus(); input.blur() })
  expect(snapshot().areas.a.title).toBe('Backend')
})

it('edits a note on double click and saves on blur', () => {
  mount(seed({ kind: 'addNote', canvasId: C, note }))
  act(() => { q('[data-canvas-note-id="n"]')!.dispatchEvent(new MouseEvent('dblclick', { bubbles: true })) })
  const textarea = q<HTMLTextAreaElement>('textarea')!
  typeInto(textarea, 'use pnpm, not npm')
  act(() => { textarea.focus(); textarea.blur() })
  expect(snapshot().notes.n.text).toBe('use pnpm, not npm')
})

it('moves an area by its header with the node and note inside it', () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note }))
  const header = q('[data-canvas-item="area"][class]')!
  pointer('pointerdown', header, 0, 0)
  pointer('pointermove', window, 100, 40)
  pointer('pointerup', window, 100, 40)
  expect(snapshot().areas.a.rect.origin).toEqual({ x: 100, y: 40 })
  expect(snapshot().nodes.n1.rect.origin).toEqual({ x: 200, y: 140 })
  expect(snapshot().notes.n.rect.origin).toEqual({ x: 400, y: 340 })
})

it('drags a note alone', () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note }))
  pointer('pointerdown', q('[data-canvas-note-id="n"]')!, 0, 0)
  pointer('pointermove', window, 60, 0)
  pointer('pointerup', window, 60, 0)
  expect(snapshot().notes.n.rect.origin).toEqual({ x: 360, y: 300 })
  expect(snapshot().areas.a.rect.origin).toEqual({ x: 0, y: 0 })
})

it("removes and recolors through the items' menus", async () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note }))
  menuPick = (items) => {
    expect(items.map((i) => i.label)).toEqual(expect.arrayContaining(['Send to Agent', 'Color', 'Remove Note']))
    return 'color:blue'
  }
  await act(async () => { q('[data-canvas-note-id="n"]')!.dispatchEvent(new CustomEvent(CANVAS_ITEM_MENU)) })
  expect(snapshot().notes.n.color).toBe('blue')
  menuPick = (items) => {
    expect(items.map((i) => i.label)).toEqual(expect.arrayContaining(['Rename', 'Review Changes', 'Worktree', 'Color', 'Remove Area']))
    return 'remove'
  }
  await act(async () => { q('[data-canvas-item="area"][class]')!.dispatchEvent(new CustomEvent(CANVAS_ITEM_MENU)) })
  expect(snapshot().areas.a).toBeUndefined()
})

it('adds a note at a point and an area around the selection, then edits them', () => {
  mount(seed())
  const noteId = addCanvasNote(WS, C, view, { x: 1000, y: 1000 })!
  expect(snapshot().notes[noteId]).toMatchObject({ rect: { origin: { x: 1000, y: 1000 } }, author: 'Anna' })
  expect(useItemGesture.getState().editing).toEqual({ kind: 'note', id: noteId })
  act(() => view.setState({ selection: ['n1'] }))
  const areaId = addCanvasArea(WS, C, view)!
  expect(snapshot().areas[areaId].rect).toEqual(rect(60, 60, 180, 180))
  expect(useItemGesture.getState().editing).toEqual({ kind: 'area', id: areaId })
})

vi.mock('../../../../services/agents/useAgentPanels', () => ({
  useAgentPanels: <T,>(_ws: string, select: (states: Record<string, never>) => T) => select({}),
}))

it('takes focus off the focused panel while an item is edited, so a terminal cannot take it back', () => {
  mount(seed({ kind: 'addNote', canvasId: C, note }))
  act(() => view.getState().focusNode('n1'))
  expect(clientStateFor(WS)!.getSnapshot().focusedPanelId).toBe('agent')
  act(() => useItemGesture.getState().setEditing({ kind: 'note', id: 'n' }))
  expect(clientStateFor(WS)!.getSnapshot().focusedPanelId).toBe('canvas-panel')
  expect(document.activeElement?.tagName).toBe('TEXTAREA')
  // Focused by the client alone (a new terminal), with no lead node.
  act(() => useItemGesture.getState().setEditing(null))
  act(() => clientStateFor(WS)!.focus('agent'))
  act(() => useItemGesture.getState().setEditing({ kind: 'note', id: 'n' }))
  expect(clientStateFor(WS)!.getSnapshot().focusedPanelId).toBe('canvas-panel')
})
