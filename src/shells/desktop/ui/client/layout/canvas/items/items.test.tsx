import React, { act } from 'react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { installClientUi } from '@kernel/interaction'
import { ContextMenuHost, showContextMenu } from '../../../../kernel/interaction'
import { clientStateFor, documentStoreFor } from '@client/document'
import { createClientIdentity, installClientIdentity } from '@client/connections'
import { rectContains, rectsOverlap } from '@workspace/canvas/contract'
import { applyOp, AREA_SIZE, MAX_NOTE_TEXT, NOTE_SIZE, type DocChange, type WorkspaceDocument } from '@workspace/document/contract'
import { canvasDocument } from '../testing.canvas'
import { openTestDocument, testRelationHost } from '../testing'
import { createCanvasView, type CanvasViewStore } from '../store'
import { CanvasViewProvider } from '../context'
import { useCanvasInteraction } from '../useCanvasInteraction'
import { AreasLayer } from './AreasLayer'
import { NotesLayer } from './NotesLayer'
import { SkillsLayer } from './SkillsLayer'
import { SelectedItemBar } from './SelectedItemBar'
import PlacementLayer from '../PlacementLayer'
import { beginSkillDrag } from './skillDrag'
import { registerCanvasDropSurface } from '../../drag'
import { canvasViewFor } from '../registry'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { entry, installFakeSkills, workspaceSkill } from '../../../../../../../test/skillsRuntime'
import { addCanvasArea, addCanvasNote } from './create'
import { RepositoryUiProvider } from '../../../../workspace/repository'
import { fakeHost, fakeVcs, installFakeRuntime } from '../../../../workspace/repository/testing'
import { soleSelectedItem } from '../selection'
import { CANVAS_ITEM_MENU, useItemGesture } from './gesture'
import { installCanvasSettings } from '../settings'
import { useCanvasUi } from '../uiState'
;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const WS = 'ws-items'
const C = 'c1'
const rect = (x: number, y: number, w = 100, h = 100) => ({ origin: { x, y }, size: { width: w, height: h } })
let container: HTMLDivElement
let root: Root
let detach: () => void
let view: CanvasViewStore
const showError = vi.fn()

function seed(...changes: DocChange[]): WorkspaceDocument {
  let doc = canvasDocument([{ nodeId: 'n1', panelId: 'agent', rect: rect(100, 100) }], C)
  for (const change of changes) {
    const result = applyOp(doc, change)
    if (result.error) throw new Error(result.error.message)
    doc = result.doc
  }
  return doc
}

function mount(doc: WorkspaceDocument, repository = fakeHost()): void {
  detach = openTestDocument(WS, doc)
  view = createCanvasView({ workspaceId: WS, canvasId: C, document: documentStoreFor(WS)!, clientState: clientStateFor(WS), animate: false })
  act(() => root.render(
    <RepositoryUiProvider host={repository}><CanvasViewProvider store={view}>
      <AreasLayer workspaceId={WS} canvasId={C} />
      <NotesLayer workspaceId={WS} canvasId={C} />
      <SkillsLayer workspaceId={WS} canvasId={C} />
      <SelectedItemBar workspaceId={WS} canvasId={C} />
      <ContextMenuHost />
    </CanvasViewProvider></RepositoryUiProvider>,
  ))
}

const snapshot = () => documentStoreFor(WS)!.getSnapshot().canvases[C]
const q = <T extends Element = HTMLElement>(selector: string) => container.querySelector(selector) as T | null
const openMenu = (selector: string) => act(async () => { q(selector)!.dispatchEvent(new CustomEvent(CANVAS_ITEM_MENU)) })
const rows = () => [...document.querySelectorAll('[data-context-menu] [role^="menuitem"]')] as HTMLElement[]
const click = (el: Element) => act(async () => { el.dispatchEvent(new MouseEvent('click', { bubbles: true })) })
const pointer = (type: string, target: EventTarget, x: number, y: number) =>
  act(() => { target.dispatchEvent(new MouseEvent(type, { bubbles: true, button: 0, clientX: x, clientY: y })) })

function typeInto(el: HTMLInputElement | HTMLTextAreaElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value')!.set!
  setter.call(el, value)
  act(() => { el.dispatchEvent(new Event('input', { bubbles: true })) })
}

beforeEach(() => {
  showError.mockClear()
  useCanvasUi.setState({ activeTool: 'select' })
  installClientIdentity(createClientIdentity({ device: { name: 'Anna', publicKey: 'FP' }, features: [] }))
  installClientUi({ showError, showContextMenu } as never)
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

it('draws areas and notes with their title and text, and the author of another\'s note', () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note }, { kind: 'addNote', canvasId: C, note: { ...note, id: 'theirs', author: 'Claude' } }))
  expect(q('[data-canvas-area-id="a"]')).not.toBeNull()
  expect(container.textContent).toContain('API')
  expect(q('[data-canvas-note-id="n"]')!.textContent).toContain('use pnpm')
  expect(q('[data-canvas-note-id="n"]')!.textContent).not.toContain('Anna')
  expect(q('[data-canvas-note-id="theirs"]')!.textContent).toContain('Claude')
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

it('Escape saves what was written in a note', () => {
  mount(seed({ kind: 'addNote', canvasId: C, note }))
  act(() => useItemGesture.getState().setEditing({ kind: 'note', id: 'n' }))
  const textarea = q<HTMLTextAreaElement>('textarea')!
  typeInto(textarea, 'kept')
  act(() => { textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })) })
  expect(q('textarea')).toBeNull()
  expect(snapshot().notes.n.text).toBe('kept')
})

it('a note left empty stays', () => {
  mount(seed())
  act(() => { addCanvasNote(WS, C, view, { x: 1000, y: 1000 }) })
  expect(Object.keys(snapshot().notes)).toHaveLength(1)
  act(() => q('textarea')!.blur())
  expect(Object.values(snapshot().notes)).toMatchObject([{ text: '' }])
})

it('a note grows to show the text written in it', () => {
  mount(seed({ kind: 'addNote', canvasId: C, note }))
  act(() => useItemGesture.getState().setEditing({ kind: 'note', id: 'n' }))
  const textarea = q<HTMLTextAreaElement>('textarea')!
  Object.defineProperty(textarea, 'scrollHeight', { value: 240 })
  typeInto(textarea, 'many lines')
  expect(q('[data-canvas-note-id="n"]')!.style.height).toBe('240px')
  act(() => textarea.blur())
  expect(snapshot().notes.n).toMatchObject({ text: 'many lines', rect: rect(300, 300, 200, 240) })
})

const press = (selector: string) => {
  pointer('mousedown', q(selector)!, 0, 0)
  pointer('mouseup', window, 0, 0)
}
const bar = () => q('[data-canvas-item-bar]')

it('a click selects an item in place of the panels and shows its bar; another edits it', async () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note }))
  act(() => view.getState().focusNode('n1'))
  expect(bar()).toBeNull()
  press('[data-canvas-note-id="n"]')
  expect(view.getState().selection).toEqual([])
  expect(clientStateFor(WS)!.getSnapshot().focusedPanelId).toBe('canvas-panel')
  expect(bar()!.dataset.canvasItemBar).toBe('note')
  expect(q('textarea')).toBeNull()
  await click(q('[data-canvas-item-bar] [aria-label="blue"]')!)
  expect(snapshot().notes.n.color).toBe('blue')
  press('[data-canvas-note-id="n"]')
  expect(q('textarea')).not.toBeNull()
  press('[data-canvas-item="area"]')
  expect(bar()!.dataset.canvasItemBar).toBe('area')
  // Selecting a panel lets go of the item.
  act(() => view.getState().selectNodes(['n1']))
  expect(bar()).toBeNull()
  expect(soleSelectedItem(view.getState())).toBeNull()
})

it("the bar's Delete removes a note, which is then no longer selected", async () => {
  mount(seed({ kind: 'addNote', canvasId: C, note }))
  press('[data-canvas-note-id="n"]')
  await click(q('[aria-label="Delete note"]')!)
  expect(snapshot().notes).toEqual({})
  expect(bar()).toBeNull()
  expect(soleSelectedItem(view.getState())).toBeNull()
})

it('zooming changes nothing in what is drawn: the canvas scales it all', () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note }))
  press('[data-canvas-item="area"]')
  expect(bar()).not.toBeNull()
  const drawn = container.innerHTML
  for (const zoom of [0.3, 2]) {
    act(() => view.getState().setZoomAndOffset(zoom, { x: 0, y: 0 }))
    expect(container.innerHTML).toBe(drawn)
  }
})

it('moves an area by its header with the node and note inside it', () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note }))
  const header = q('[data-canvas-item="area"][class]')!
  pointer('mousedown', header, 0, 0)
  pointer('mousemove', window, 100, 40)
  pointer('mouseup', window, 100, 40)
  expect(snapshot().areas.a.rect.origin).toEqual({ x: 100, y: 40 })
  expect(snapshot().nodes.n1.rect.origin).toEqual({ x: 200, y: 140 })
  expect(snapshot().notes.n.rect.origin).toEqual({ x: 400, y: 340 })
})

it('drags a note alone', () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note }))
  pointer('mousedown', q('[data-canvas-note-id="n"]')!, 0, 0)
  pointer('mousemove', window, 60, 0)
  pointer('mouseup', window, 60, 0)
  expect(snapshot().notes.n.rect.origin).toEqual({ x: 360, y: 300 })
  expect(snapshot().areas.a.rect.origin).toEqual({ x: 0, y: 0 })
})

it("recolors and removes through the items' menus", async () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note }))
  await openMenu('[data-canvas-note-id="n"]')
  expect(rows().map((row) => row.textContent)).toEqual(['Edit', 'Send to Agent', 'Remove Note'])
  await click(q('[data-context-menu] [aria-label="blue"]')!)
  expect(snapshot().notes.n.color).toBe('blue')
  expect(q('[data-context-menu]')).toBeNull()
  await openMenu('[data-canvas-note-id="n"]')
  await click(q('[data-context-menu] [aria-label="Default"]')!)
  expect(snapshot().notes.n.color).toBeUndefined()
  await openMenu('[data-canvas-item="area"]')
  expect(rows().map((row) => row.textContent)).toEqual(['Rename', 'Review Changes', 'Delete Area…'])
  const confirmRemoveArea = vi.fn().mockResolvedValue('area')
  installClientUi({ showError, showContextMenu, confirmRemoveArea } as never)
  await click(rows().at(-1)!)
  expect(confirmRemoveArea).toHaveBeenCalledWith({ title: area.title, panels: 1, items: 1 })
  expect(snapshot().areas.a).toBeUndefined()
  expect(snapshot().notes.n).toBeDefined()
})

it("binds an area with the worktree switch of a terminal's tab", async () => {
  const worktrees = [
    { id: 'main', path: '/repo', color: 'green', status: 'ready' as const },
    { id: 'feature', path: '/feature', color: 'cyan', status: 'ready' as const },
  ]
  const runtime = installFakeRuntime(fakeVcs(() => ({
    worktrees: [
      { path: '/repo', branch: 'main', isBare: false, isCurrent: true },
      { path: '/feature', branch: 'feature', isBare: false, isCurrent: false },
    ],
  })))
  try {
    mount(seed({ kind: 'addArea', canvasId: C, area }, ...worktrees.map((worktree) => ({ kind: 'setWorktree' as const, worktree }))), fakeHost({ worktrees }))
    await act(async () => {})
    const button = () => q<HTMLButtonElement>('button[aria-label="Worktree"]')!
    expect(button().textContent).toBe('')
    await click(button())
    expect(rows().map((row) => row.textContent)).toEqual(['No worktree', 'main', 'feature'])
    await click(rows()[2])
    expect(snapshot().areas.a.worktreeId).toBe('feature')
    expect(button().textContent).toBe('feature')
    await click(button())
    expect(rows().map((row) => row.textContent)).toEqual(['Focus “feature” on canvas', 'No worktree', 'main', 'feature'])
    await click(rows()[1])
    expect(snapshot().areas.a.worktreeId).toBeUndefined()
  } finally { runtime.uninstall() }
})

it('keeps a press on an item from the canvas, except under the hand tool', () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note }))
  const reached = vi.fn()
  // React's root listens on the container, so a kept press stops there.
  document.body.addEventListener('mousedown', reached)
  const items = ['[data-canvas-note-id="n"]', '[data-canvas-item="area"][class]']
  for (const item of items) {
    pointer('mousedown', q(item)!, 0, 0)
    pointer('mouseup', window, 0, 0)
  }
  expect(reached).not.toHaveBeenCalled()
  useCanvasUi.setState({ activeTool: 'hand' })
  for (const item of items) {
    pointer('mousedown', q(item)!, 0, 0)
    pointer('mousemove', window, 60, 0)
    pointer('mouseup', window, 60, 0)
  }
  expect(reached).toHaveBeenCalledTimes(2)
  expect(snapshot().notes.n.rect.origin).toEqual({ x: 300, y: 300 })
  document.body.removeEventListener('mousedown', reached)
  expect(snapshot().areas.a.rect.origin).toEqual({ x: 0, y: 0 })
})

it('resizes from any edge', () => {
  mount(seed({ kind: 'addNote', canvasId: C, note }))
  pointer('mousedown', q('[data-canvas-note-id="n"] [data-resize-overlay="left"]')!, 0, 0)
  pointer('mousemove', window, -40, 0)
  pointer('mouseup', window, -40, 0)
  expect(snapshot().notes.n.rect).toEqual(rect(260, 300, 240, 100))
})

it('snaps a resize to the grid on release, only with the snap setting on', async () => {
  let snapToGrid = false
  installCanvasSettings({ client: { get: () => snapToGrid, subscribe: () => () => {} } as never })
  try {
    mount(seed({ kind: 'addNote', canvasId: C, note }))
    const resize = async (by: number) => {
      pointer('mousedown', q('[data-canvas-note-id="n"] [data-resize-overlay="right"]')!, 0, 0)
      pointer('mousemove', window, by, 0)
      await act(() => new Promise<void>((done) => { requestAnimationFrame(() => done()) }))
      const shown = q('[data-canvas-note-id="n"]')!.style.width
      pointer('mouseup', window, by, 0)
      return shown
    }
    expect(await resize(13)).toBe('213px')
    expect(snapshot().notes.n.rect.size.width).toBe(213)
    snapToGrid = true
    expect(await resize(14)).toBe('227px')
    expect(snapshot().notes.n.rect.size.width).toBe(220)
  } finally { installCanvasSettings(null) }
})

it('Escape cancels a move', () => {
  mount(seed({ kind: 'addNote', canvasId: C, note }))
  pointer('mousedown', q('[data-canvas-note-id="n"]')!, 0, 0)
  pointer('mousemove', window, 60, 0)
  expect(q('[data-canvas-note-id="n"]')!.style.left).toBe('360px')
  act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })) })
  pointer('mouseup', window, 60, 0)
  expect(q('[data-canvas-note-id="n"]')!.style.left).toBe('300px')
  expect(snapshot().notes.n.rect).toEqual(note.rect)
})

it('adds a note at a point and an area around the selection, then edits them', () => {
  mount(seed())
  addCanvasNote(WS, C, view, { x: 1003, y: 1000 })
  const [[noteId, added]] = Object.entries(snapshot().notes)
  expect(added).toMatchObject({ rect: { origin: { x: 1000, y: 1000 } }, author: 'Anna' })
  expect(useItemGesture.getState().editing).toEqual({ kind: 'note', id: noteId })
  act(() => view.getState().selectNodes(['n1']))
  addCanvasArea(WS, C, view)
  expect(view.getState().pendingPlacement).toBeNull()
  const [areaId] = Object.keys(snapshot().areas)
  expect(snapshot().areas[areaId].rect).toEqual(rect(60, 60, 180, 180))
  expect(useItemGesture.getState().editing).toEqual({ kind: 'area', id: areaId })
})

const agents = vi.hoisted(() => ({ states: {} as Record<string, unknown> }))
vi.mock('../../../../services/agents/useAgentPanels', () => ({
  useAgentPanels: <T,>(_ws: string, select: (states: Record<string, unknown>) => T) => select(agents.states),
}))

it('counts the agents and changed lines of what is in an area, in its header', () => {
  const state = (over: object) => ({ present: true, ...over })
  agents.states = {
    agent: state({ status: 'running', changedLines: { additions: 5, deletions: 2 } }),
    outside: state({ status: 'running', changedLines: { additions: 100, deletions: 0 } }),
  }
  try {
    mount(seed({ kind: 'addArea', canvasId: C, area }))
    const header = q('[data-canvas-item="area"][class]')!
    expect(header.textContent).toContain('1 working')
    expect(header.textContent).toContain('+5 −2')
    expect(header.textContent).not.toContain('waiting')
  } finally { agents.states = {} }
})

it('keeps a locked node when its area moves', () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }))
  act(() => view.getState().toggleLock('n1'))
  pointer('mousedown', q('[data-canvas-item="area"][class]')!, 0, 0)
  pointer('mousemove', window, 100, 40)
  expect(view.getState().nodes.n1.origin).toEqual({ x: 100, y: 100 })
  pointer('mouseup', window, 100, 40)
  expect(snapshot().areas.a.rect.origin).toEqual({ x: 100, y: 40 })
  expect(snapshot().nodes.n1.rect.origin).toEqual({ x: 100, y: 100 })
})

it('Escape puts an area and the nodes it was moving back', () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }))
  pointer('mousedown', q('[data-canvas-item="area"][class]')!, 0, 0)
  pointer('mousemove', window, 100, 40)
  expect(view.getState().nodes.n1.origin).toEqual({ x: 200, y: 140 })
  act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })) })
  pointer('mouseup', window, 100, 40)
  expect(view.getState().nodes.n1.origin).toEqual({ x: 100, y: 100 })
  expect(snapshot().nodes.n1.rect.origin).toEqual({ x: 100, y: 100 })
  expect(snapshot().areas.a.rect).toEqual(area.rect)
})

it('drops a move or an edit of an item someone else removed', () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note }))
  pointer('mousedown', q('[data-canvas-item="area"][class]')!, 0, 0)
  pointer('mousemove', window, 100, 40)
  act(() => { documentStoreFor(WS)!.propose({ kind: 'removeArea', canvasId: C, id: 'a' }) })
  pointer('mouseup', window, 100, 40)
  expect(useItemGesture.getState().moving).toBeNull()
  expect(view.getState().nodes.n1.origin).toEqual({ x: 100, y: 100 })
  act(() => useItemGesture.getState().setEditing({ kind: 'note', id: 'n' }))
  act(() => { documentStoreFor(WS)!.propose({ kind: 'removeNote', canvasId: C, id: 'n' }) })
  expect(q('textarea')).toBeNull()
  expect(snapshot().notes).toEqual({})
})

it('holds the canvas still while an item moves', () => {
  mount(seed({ kind: 'addNote', canvasId: C, note }))
  const el = document.createElement('div')
  document.body.appendChild(el)
  let wheel!: ReturnType<typeof useCanvasInteraction>['handleWheel']
  const Probe = () => { wheel = useCanvasInteraction({ current: el }, view).handleWheel; return null }
  const probe = createRoot(el)
  act(() => probe.render(<Probe />))
  const scroll = () => {
    const event = new WheelEvent('wheel', { cancelable: true, deltaX: 4, deltaY: 2 })
    Object.defineProperty(event, 'target', { value: el })
    act(() => wheel(event as never))
  }
  const start = view.getState().viewportOffset
  pointer('mousedown', q('[data-canvas-note-id="n"]')!, 0, 0)
  pointer('mousemove', window, 60, 0)
  scroll()
  expect(view.getState().viewportOffset).toEqual(start)
  pointer('mouseup', window, 60, 0)
  scroll()
  expect(view.getState().viewportOffset).not.toEqual(start)
  act(() => probe.unmount())
  el.remove()
})

it('keeps a note too long to save in its field and says so', () => {
  mount(seed({ kind: 'addNote', canvasId: C, note }))
  act(() => useItemGesture.getState().setEditing({ kind: 'note', id: 'n' }))
  const long = 'x'.repeat(MAX_NOTE_TEXT + 1)
  typeInto(q<HTMLTextAreaElement>('textarea')!, long)
  act(() => { q('textarea')!.focus(); q('textarea')!.blur() })
  expect(showError).toHaveBeenCalledTimes(1)
  expect(q<HTMLTextAreaElement>('textarea')!.value).toBe(long)
  expect(snapshot().notes.n.text).toBe('use pnpm')
})

it.each([
  ['note', addCanvasNote, NOTE_SIZE],
  ['area', addCanvasArea, AREA_SIZE],
] as const)('a new %s is placed as a panel: a spot is picked, then it is edited there', (kind, add, size) => {
  mount(seed())
  act(() => view.getState().setContainerSize({ width: 2000, height: 1200 }))
  const items = () => Object.values(kind === 'note' ? snapshot().notes : snapshot().areas)
  act(() => add(WS, C, view))
  const spots = view.getState().pendingPlacement!.candidates
  expect(spots.length).toBeGreaterThan(1)
  for (const spot of spots) expect(spot.size).toEqual(size)
  expect(items()).toEqual([])
  act(() => view.getState().cancelPlacement())
  expect(items()).toEqual([])
  expect(useItemGesture.getState().editing).toBeNull()

  act(() => add(WS, C, view))
  act(() => { view.getState().pickPlacementSpot(1) })
  expect(view.getState().pendingPlacement).toBeNull()
  const [item] = items()
  expect(item.rect).toEqual({ origin: spots[1].point, size })
  expect(useItemGesture.getState().editing).toEqual({ kind, id: item.id })
  expect(soleSelectedItem(view.getState())).toEqual({ kind, id: item.id })
})

it('a new area is shown whole with room around it, zooming out only as needed', () => {
  mount(seed())
  const shown = (size: { width: number; height: number }, add: () => void) => {
    act(() => { view.getState().setContainerSize(size); view.getState().setZoomAndOffset(0.76, { x: 0, y: 0 }) })
    act(add)
    const heading = view.getState().cameraHeading()
    act(() => view.getState().stopCamera())
    return heading
  }
  const pick = () => { addCanvasArea(WS, C, view); view.getState().pickPlacementSpot(0) }
  const small = shown({ width: 1080, height: 636 }, pick)
  const { origin } = view.getState().selectedRects()[0]
  expect(small.center).toEqual({ x: origin.x + AREA_SIZE.width / 2, y: origin.y + AREA_SIZE.height / 2 })
  expect(small.zoom).toBeCloseTo((636 - 192) / AREA_SIZE.height)
  expect(shown({ width: 1080, height: 636 }, () => addCanvasArea(WS, C, view, { x: 4000, y: 4000 })))
    .toEqual({ center: { x: 4000 + AREA_SIZE.width / 2, y: 4000 + AREA_SIZE.height / 2 }, zoom: small.zoom })
  expect(shown({ width: 3000, height: 2000 }, pick).zoom).toBe(0.76)
})

it('placed freely, a note stays clear of panels and an area may lie around them', () => {
  mount(seed())
  act(() => view.getState().setContainerSize({ width: 2000, height: 1200 }))
  const node = rect(100, 100)
  act(() => { addCanvasNote(WS, C, view); view.getState().setFreeArmed(true); view.getState().commitFreePlacement({ x: 150, y: 150 }) })
  expect(rectsOverlap(Object.values(snapshot().notes)[0].rect, node)).toBe(false)
  act(() => { addCanvasArea(WS, C, view); view.getState().setFreeArmed(true); view.getState().commitFreePlacement({ x: 150, y: 150 }) })
  expect(Object.values(snapshot().areas)[0].rect.origin).toEqual({ x: 160 - AREA_SIZE.width / 2, y: 160 - AREA_SIZE.height / 2 })
})

it('placing freely, the offered spots let the click through', () => {
  mount(seed())
  act(() => view.getState().setContainerSize({ width: 2000, height: 1200 }))
  act(() => root.render(<CanvasViewProvider store={view}><PlacementLayer /></CanvasViewProvider>))
  act(() => addCanvasArea(WS, C, view))
  const spot = () => q('[data-ghost-candidate]')!.style.pointerEvents
  expect(spot()).toBe('auto')
  act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'f' })) })
  expect(spot()).toBe('none')
})

it('with an area selected a note goes into it, and a full area grows for it', () => {
  const full = { ...area, rect: rect(60, 60, 180, 180) }
  mount(seed({ kind: 'addArea', canvasId: C, area: full }))
  act(() => view.getState().setContainerSize({ width: 2000, height: 1200 }))
  press('[data-canvas-item="area"]')
  act(() => addCanvasNote(WS, C, view))
  const [spot] = view.getState().pendingPlacement!.candidates
  expect(spot.grows).toBeDefined()
  act(() => view.getState().cancelPlacement())
  expect(snapshot().areas.a.rect).toEqual(full.rect)
  press('[data-canvas-item="area"]')
  act(() => addCanvasNote(WS, C, view))
  act(() => { view.getState().pickPlacementSpot(0) })
  expect(snapshot().areas.a.rect).toEqual(spot.grows!.to)
  expect(rectContains(snapshot().areas.a.rect, Object.values(snapshot().notes)[0].rect)).toBe(true)
})

it('a note goes to the left of the focused panel, and below a selected note', () => {
  mount(seed({ kind: 'addNote', canvasId: C, note }))
  act(() => view.getState().setContainerSize({ width: 2000, height: 1200 }))
  act(() => view.getState().focusNode('n1'))
  act(() => addCanvasNote(WS, C, view))
  expect(view.getState().pendingPlacement!.candidates[0].point).toEqual({ x: 100 - 40 - NOTE_SIZE.width, y: 100 })
  act(() => view.getState().cancelPlacement())
  press('[data-canvas-note-id="n"]')
  act(() => addCanvasNote(WS, C, view))
  const [{ point }] = view.getState().pendingPlacement!.candidates
  expect(point.y).toBeGreaterThanOrEqual(400)
})

it('never offers to connect a new note, nor connects it', () => {
  const relations = testRelationHost({ definitions: [...PANEL_DEFINITIONS] })
  try {
    mount(seed())
    act(() => { view.getState().setContainerSize({ width: 2000, height: 1200 }); view.getState().focusNode('n1') })
    act(() => root.render(<CanvasViewProvider store={view}><PlacementLayer /></CanvasViewProvider>))
    act(() => addCanvasNote(WS, C, view))
    expect(container.querySelector('[data-ghost-candidate]')).not.toBeNull()
    expect(container.querySelector('path')).toBeNull()
    act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'c' })) })
    act(() => { view.getState().pickPlacementSpot(0) })
    expect(Object.values(snapshot().notes)).toHaveLength(1)
    expect(documentStoreFor(WS)!.getSnapshot().relations).toEqual({})
  } finally { relations.uninstall() }
})

it('puts the suggested area around what it belongs with, only when that is taken', () => {
  const relations = testRelationHost({ definitions: [...PANEL_DEFINITIONS] })
  try {
    mount(seed(
      { kind: 'addNote', canvasId: C, note: { id: 'given', rect: { origin: { x: -180, y: 100 }, size: NOTE_SIZE }, text: '' } },
      { kind: 'addRelation', relation: { id: 'r', from: { kind: 'note', id: 'given' }, to: { kind: 'panel', id: 'agent' } } },
      { kind: 'addArea', canvasId: C, area: { id: 'elsewhere', rect: { origin: { x: 0, y: 4000 }, size: { width: 800, height: 600 } }, title: '' } },
    ))
    act(() => { view.getState().setContainerSize({ width: 2000, height: 1200 }); view.getState().focusNode('n1') })
    act(() => root.render(<CanvasViewProvider store={view}><PlacementLayer /></CanvasViewProvider>))
    const areas = () => Object.values(snapshot().areas).filter((area) => area.id !== 'elsewhere')
    act(() => addCanvasNote(WS, C, view))
    expect(container.querySelector('[data-placement-area="false"]')).not.toBeNull()
    act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'a' })) })
    const spot = view.getState().pendingPlacement!.candidates[0]
    act(() => { view.getState().pickPlacementSpot(0) })
    expect(areas()).toHaveLength(1)
    for (const inside of [snapshot().nodes.n1.rect, snapshot().notes.given.rect, { origin: spot.point, size: spot.size }]) {
      expect(rectContains(areas()[0].rect, inside)).toBe(true)
    }
  } finally { relations.uninstall() }
})

it('a panel only selected counts as the focused one: a note goes beside it', () => {
  mount(seed({ kind: 'addPanel', record: { id: 'far', type: 'terminal', title: 'far', fields: {} }, at: { to: 'canvas', canvasId: C, nodeId: 'n2', stackId: 's2', rect: rect(3000, 100) } }))
  act(() => { view.getState().setContainerSize({ width: 2000, height: 1200 }); view.getState().selectNodes(['n2']) })
  act(() => addCanvasNote(WS, C, view))
  expect(view.getState().pendingPlacement!.candidates[0].point).toEqual({ x: 3000 - 40 - NOTE_SIZE.width, y: 100 })
  act(() => view.getState().cancelPlacement())
})

it('with one spot recommended, a new note goes straight to a free spot', () => {
  installCanvasSettings({ client: { get: (key: string) => key === 'placementSpots' ? 1 : undefined, subscribe: () => () => {} } } as never)
  try {
    mount(seed())
    act(() => view.getState().setContainerSize({ width: 2000, height: 1200 }))
    act(() => addCanvasNote(WS, C, view))
    expect(view.getState().pendingPlacement).toBeNull()
    expect(rectsOverlap(Object.values(snapshot().notes)[0].rect, rect(100, 100))).toBe(false)
  } finally { installCanvasSettings(null) }
})

it('with no spots recommended, the person clicks where a new note goes', () => {
  installCanvasSettings({ client: { get: (key: string) => key === 'placementSpots' ? 0 : undefined, subscribe: () => () => {} } } as never)
  try {
    mount(seed())
    act(() => view.getState().setContainerSize({ width: 2000, height: 1200 }))
    act(() => root.render(<CanvasViewProvider store={view}><PlacementLayer /></CanvasViewProvider>))
    act(() => addCanvasNote(WS, C, view))
    expect(container.querySelector('[data-ghost-candidate]')).toBeNull()
    // There are no spots to go back to.
    act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'f' })) })
    expect(container.querySelector('[data-placement-surface]')).not.toBeNull()
    act(() => { view.getState().commitFreePlacement({ x: 1500, y: 900 }) })
    expect(rectContains(Object.values(snapshot().notes)[0].rect, { origin: { x: 1500, y: 900 }, size: { width: 1, height: 1 } })).toBe(true)
  } finally { installCanvasSettings(null) }
})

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

const skill = { id: 's', rect: rect(300, 300, 240, 40), names: ['pdf'] }
const skillItem = () => q('[data-canvas-skill="pdf"]')!

it('shows the state of a skill and installs a missing one again', async () => {
  const fake = installFakeSkills(WS, { installed: [workspaceSkill('pdf')], index: [entry('cat/pdf', 'owner/repo', { name: 'PDF' })] })
  try {
    mount(seed({ kind: 'addSkill', canvasId: C, skill }))
    await act(async () => {})
    expect(skillItem().textContent).toBe('pdf')
    expect(skillItem().title).toBe('pdf\n\nAbout pdf')
    await openMenu('[data-canvas-skill="pdf"]')
    expect(rows().map((row) => row.textContent)).toEqual(['Open SKILL.md', 'Remove from Canvas'])
    await act(async () => fake.emit([workspaceSkill('pdf', { state: 'installing' })]))
    expect(skillItem().dataset.skillState).toBe('installing')
    await act(async () => fake.emit([workspaceSkill('pdf', { state: 'failed', error: 'offline' })]))
    expect(skillItem().textContent).toBe('pdfFailed')
    expect(skillItem().title).toBe('pdf\n\noffline')
    // Uninstalled: the item stays and finds the skill in the catalog.
    await act(async () => fake.emit([]))
    expect(skillItem().textContent).toBe('pdfNot installed')
    await click(q('button[aria-label="Install again"]')!)
    expect(fake.skills.install).toHaveBeenCalledWith({ skill: expect.objectContaining({ id: 'cat/pdf' }) })
  } finally { fake.remove() }
})

it('moves a skill with its area, and removing it leaves it installed', async () => {
  const fake = installFakeSkills(WS, { installed: [workspaceSkill('pdf')] })
  try {
    mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addSkill', canvasId: C, skill }))
    pointer('mousedown', q('[data-canvas-item="area"][class]')!, 0, 0)
    pointer('mousemove', window, 100, 40)
    pointer('mouseup', window, 100, 40)
    expect(snapshot().skills.s.rect.origin).toEqual({ x: 400, y: 340 })
    await openMenu('[data-canvas-skill="pdf"]')
    await click(rows().at(-1)!)
    expect(snapshot().skills).toEqual({})
    expect(fake.skills.uninstall).not.toHaveBeenCalled()
  } finally { fake.remove() }
})

it('drops a skill where it falls, or beside the agent it falls on, connected to it', () => {
  const fake = installFakeSkills(WS)
  const relations = testRelationHost({ definitions: [...PANEL_DEFINITIONS] })
  const surface = document.createElement('div')
  surface.setAttribute('data-canvas-container', '')
  surface.dataset.canvasId = C
  surface.innerHTML = '<div data-node-id="n1" data-active-panel-id="agent"></div>'
  ;(surface.firstElementChild as HTMLElement).getBoundingClientRect = () => new DOMRect(100, 100, 100, 100)
  document.elementFromPoint = () => surface
  const stop = registerCanvasDropSurface({ workspaceId: WS, canvasId: C, getElement: () => surface, getViewport: () => ({ offset: { x: 0, y: 0 }, zoom: 1 }) })
  const drag = (x: number, y: number, over?: () => void) => {
    beginSkillDrag({ button: 0, clientX: 5, clientY: 5, currentTarget: null } as never, WS, C, { name: 'pdf' })
    pointer('mousemove', window, x, y)
    over?.()
    pointer('mouseup', window, x, y)
  }
  try {
    mount(seed())
    container.append(surface)
    drag(800, 700)
    // Held by its middle (240 x 40).
    expect(Object.values(snapshot().skills)).toMatchObject([{ names: ['pdf'], rect: { origin: { x: 680, y: 680 } } }])
    const emphasis = () => canvasViewFor(WS, C)!.getState().emphasis['skill-drop']
    drag(150, 150, () => expect(emphasis()).toBeDefined())
    expect(emphasis()?.ids ?? []).toHaveLength(0)
    const [line] = Object.values(documentStoreFor(WS)!.getSnapshot().relations)
    expect(line).toMatchObject({ from: { kind: 'skill' }, to: { kind: 'panel', id: 'agent' } })
    expect(snapshot().skills[line.from.id].rect.origin).toEqual({ x: -180, y: 100 })
  } finally { stop(); fake.remove(); relations.uninstall() }
})

it('joins a skill dragged onto another into a list, and takes one dragged out of it out', async () => {
  const fake = installFakeSkills(WS, { installed: [workspaceSkill('pdf'), workspaceSkill('docx')] })
  const surface = container
  surface.setAttribute('data-canvas-container', '')
  surface.dataset.canvasId = C
  document.elementFromPoint = () => surface
  const stop = registerCanvasDropSurface({ workspaceId: WS, canvasId: C, getElement: () => surface, getViewport: () => ({ offset: { x: 0, y: 0 }, zoom: 1 }) })
  surface.getBoundingClientRect = () => new DOMRect(0, 0, 2000, 2000)
  const item = (id: string) => q(`[data-canvas-skill-id="${id}"]`)!
  const at = (id: string, x: number, y: number) => { item(id).getBoundingClientRect = () => new DOMRect(x, y, 240, 100) }
  const names = () => Object.values(snapshot().skills).map((s) => s.names)
  try {
    mount(seed({ kind: 'addSkill', canvasId: C, skill }, { kind: 'addSkill', canvasId: C, skill: { id: 'd', rect: rect(300, 600, 240, 40), names: ['docx'] } }))
    at('s', 300, 300)
    pointer('mousedown', item('d'), 310, 610)
    pointer('mousemove', window, 320, 320)
    expect(item('s').style.boxShadow).toContain('--focus-blue')
    pointer('mouseup', window, 320, 320)
    expect(names()).toEqual([['pdf', 'docx']])
    expect(item('s').style.boxShadow).not.toContain('--focus-blue')
    expect(item('s').textContent).toContain('2 skills')

    // The list has the color, its skills have their own rows.
    await openMenu('[data-canvas-skill="docx"]')
    expect(document.querySelector('[data-context-menu] [aria-label="Color"]')).toBeNull()
    act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })) })

    // Let go over the list it is in, it stays.
    pointer('mousedown', q('[data-canvas-skill="docx"]')!, 320, 380)
    pointer('mousemove', window, 340, 360)
    pointer('mouseup', window, 340, 360)
    expect(names()).toEqual([['pdf', 'docx']])
    pointer('mousedown', q('[data-canvas-skill="docx"]')!, 320, 380)
    pointer('mousemove', window, 900, 700)
    pointer('mouseup', window, 900, 700)
    expect(names()).toEqual([['pdf'], ['docx']])
    expect(snapshot().skills.s.rect).toEqual(rect(300, 300, 240, 40))
  } finally { stop(); fake.remove() }
})

const card = { id: 's', rect: rect(400, 400, 240, 40), names: ['pdf'] }

it.each([
  ['area', { kind: 'addArea', canvasId: C, area: { ...area, rect: rect(1000, 1000, 400, 300) } }, '[data-canvas-item="area"]', 'areas', 'a'],
  ['note', { kind: 'addNote', canvasId: C, note }, '[data-canvas-note-id="n"]', 'notes', 'n'],
  ['skill', { kind: 'addSkill', canvasId: C, skill: card }, '[data-canvas-skill-id="s"]', 'skills', 's'],
] as const)('selects, recolors and removes a canvas item of any kind: %s', async (kind, add, selector, key, id) => {
  const restore = installFakeSkills(WS, { installed: [workspaceSkill('pdf')] }).remove
  try {
    mount(seed(add as DocChange))
    // A drag of the test before swallows the click that ends it, until the next tick.
    await act(async () => {})
    const el = q(selector)!
    pointer('mousedown', el, 10, 10)
    pointer('mouseup', window, 10, 10)
    expect(soleSelectedItem(view.getState())).toEqual({ kind, id })
    const bar = () => q(`[data-canvas-item-bar="${kind}"]`)!
    expect(bar().querySelector('[aria-label="Default"]')!.getAttribute('aria-pressed')).toBe('true')
    await click(bar().querySelector('[aria-label="blue"]')!)
    expect(snapshot()[key][id].color).toBe('blue')
    await click(bar().querySelector('[aria-label="Default"]')!)
    expect(snapshot()[key][id].color).toBeUndefined()
    await click([...bar().querySelectorAll('button')].at(-1)!)
    expect(snapshot()[key][id]).toBeUndefined()
    expect(soleSelectedItem(view.getState())).toBeNull()
  } finally { restore() }
})

it('a second click on a skill edits nothing: it has no text', () => {
  mount(seed({ kind: 'addSkill', canvasId: C, skill: card }))
  for (let i = 0; i < 2; i++) {
    pointer('mousedown', q('[data-canvas-skill-id="s"]')!, 10, 10)
    pointer('mouseup', window, 10, 10)
  }
  expect(soleSelectedItem(view.getState())).toEqual({ kind: 'skill', id: 's' })
  expect(useItemGesture.getState().editing).toBeNull()
})

it('a new note goes below a selected skill, as below a selected note', () => {
  mount(seed({ kind: 'addSkill', canvasId: C, skill: card }))
  act(() => {
    view.getState().setContainerSize({ width: 1600, height: 1000 })
    view.getState().selectItem({ kind: 'skill', id: 's' })
    addCanvasNote(WS, C, view)
  })
  const [best] = view.getState().pendingPlacement!.candidates
  expect(best.point.y).toBeGreaterThanOrEqual(440)
  expect(Math.abs(best.point.x - 400)).toBeLessThan(40)
  act(() => view.getState().cancelPlacement())
})

it('Zoom to Selection frames the selected item', () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note: { ...note, rect: rect(3000, 3000, 200, 100) } }))
  act(() => view.getState().setContainerSize({ width: 1000, height: 800 }))
  act(() => { view.getState().selectItem({ kind: 'note', id: 'n' }) })
  act(() => view.getState().zoomToSelection())
  expect(view.getState().cameraHeading()).toEqual({ center: { x: 3100, y: 3050 }, zoom: 1.5 })
  act(() => view.getState().stopCamera())
})

it('dragging an item ends a camera move, and the item stays under the pointer', () => {
  mount(seed({ kind: 'addNote', canvasId: C, note }))
  act(() => view.getState().setContainerSize({ width: 1000, height: 800 }))
  pointer('mousedown', q('[data-canvas-note-id="n"]')!, 100, 100)
  // The camera travels between the press and the drag.
  act(() => {
    view.getState().setViewportOffset({ x: -40, y: 0 })
    view.getState().moveCamera({ center: { x: 5000, y: 5000 } })
  })
  pointer('mousemove', window, 160, 100)
  const { zoomLevel, viewportOffset, containerSize } = view.getState()
  expect(view.getState().cameraHeading().center.x).toBeCloseTo((containerSize.width / 2 - viewportOffset.x) / zoomLevel)
  pointer('mouseup', window, 160, 100)
  expect(snapshot().notes.n.rect.origin.x).toBe(400)
})

it('placing beside a selected item shows it with the choices, and returns to the zoom before', () => {
  mount(seed({ kind: 'addSkill', canvasId: C, skill: card }))
  act(() => {
    view.getState().setContainerSize({ width: 700, height: 500 })
    view.getState().setZoomAndOffset(1, { x: -300, y: -300 })
    view.getState().selectItem({ kind: 'skill', id: 's' })
    addCanvasNote(WS, C, view)
  })
  const { center, zoom } = view.getState().cameraHeading()
  const shown = { origin: { x: center.x - 350 / zoom, y: center.y - 250 / zoom }, size: { width: 700 / zoom, height: 500 / zoom } }
  expect(rectContains(shown, card.rect)).toBe(true)
  act(() => { view.getState().pickPlacementSpot(0) })
  const [added] = Object.values(snapshot().notes)
  expect(view.getState().cameraHeading().zoom).toBeCloseTo(1)
  expect(view.getState().cameraHeading().center).toEqual({ x: added.rect.origin.x + added.rect.size.width / 2, y: added.rect.origin.y + added.rect.size.height / 2 })
  act(() => view.getState().stopCamera())
})

it('editing an item never lets the browser scroll the canvas to it', () => {
  const focus = vi.spyOn(HTMLElement.prototype, 'focus')
  mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note }))
  for (const ref of [{ kind: 'note', id: 'n' }, { kind: 'area', id: 'a' }] as const) {
    focus.mockClear()
    act(() => useItemGesture.getState().setEditing(ref))
    expect(focus.mock.calls.length).toBeGreaterThan(0)
    for (const [options] of focus.mock.calls) expect(options).toEqual({ preventScroll: true })
  }
  focus.mockRestore()
})

const shiftClick = (selector: string) => act(() => {
  q(selector)!.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0, shiftKey: true }))
  window.dispatchEvent(new MouseEvent('mouseup'))
})
const emphasised = () => [...container.querySelectorAll<HTMLElement>('[data-emphasis="selected"]')].map((el) => el.dataset.canvasItem ?? 'area').sort()

it('Shift+click adds items of any kind to a selection of panels, rings each, and takes one out again', () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note }, { kind: 'addSkill', canvasId: C, skill: card }))
  act(() => view.getState().focusNode('n1'))
  for (const selector of ['[data-canvas-note-id="n"]', '[data-canvas-skill-id="s"]', '[data-canvas-item="area"]']) shiftClick(selector)
  expect(view.getState().selection).toEqual(['n1'])
  expect(emphasised()).toEqual(['area', 'note', 'skill'])
  // Keys are the selection's now, not the panel's.
  expect(clientStateFor(WS)!.getSnapshot().focusedPanelId).toBe('canvas-panel')
  expect(bar()).toBeNull()
  expect(useItemGesture.getState().editing).toBeNull()
  shiftClick('[data-canvas-note-id="n"]')
  expect(emphasised()).toEqual(['area', 'skill'])
  // A plain click is on that one alone.
  press('[data-canvas-skill-id="s"]')
  expect(soleSelectedItem(view.getState())).toEqual({ kind: 'skill', id: 's' })
})

it('dragging a selected item moves the panels and items selected with it, and what a selected area holds once', () => {
  mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note }, { kind: 'addSkill', canvasId: C, skill: { ...card, rect: rect(2000, 0, 240, 40) } }))
  act(() => view.getState().select({ nodes: ['n1'], items: [{ kind: 'area', id: 'a' }, { kind: 'skill', id: 's' }] }))
  pointer('mousedown', q('[data-canvas-skill-id="s"]')!, 0, 0)
  pointer('mousemove', window, 100, 40)
  pointer('mouseup', window, 100, 40)
  const { nodes, areas, notes, skills } = snapshot()
  expect([nodes.n1, areas.a, notes.n, skills.s].map((thing) => thing.rect.origin)).toEqual([{ x: 200, y: 140 }, { x: 100, y: 40 }, { x: 400, y: 340 }, { x: 2100, y: 40 }])
  expect(view.getState().selectedItems).toHaveLength(2)
})

it('a new area goes around all that is selected, panels and items', () => {
  mount(seed({ kind: 'addNote', canvasId: C, note }))
  act(() => view.getState().selectAll())
  act(() => addCanvasArea(WS, C, view))
  expect(Object.values(snapshot().areas)[0].rect).toEqual(rect(60, 60, 480, 380))
})

it('a connection dragged over an area marks its port, not the area', () => {
  const relations = testRelationHost({ definitions: [...PANEL_DEFINITIONS] })
  try {
    mount(seed({ kind: 'addArea', canvasId: C, area }, { kind: 'addNote', canvasId: C, note }, { kind: 'addSkill', canvasId: C, skill: card }))
    const ends = [...container.querySelectorAll<HTMLElement>('[data-relation-end]')]
    ends.forEach((el, i) => { el.getBoundingClientRect = () => new DOMRect(1000 * i, 5000, 50, 50) })
    const at = (match: string) => 1000 * ends.findIndex((el) => el.dataset.relationEnd === match) + 25
    const areaIn = JSON.stringify({ kind: 'area', id: 'a', port: 'in' })
    const port = q<HTMLButtonElement>('[data-canvas-skill-id="s"] button[aria-label^="Drag to"]')!
    const fire = (target: EventTarget, type: string, x: number) =>
      act(() => { target.dispatchEvent(new MouseEvent(type, { bubbles: true, button: 0, clientX: x, clientY: 5025 })) })
    fire(port, 'pointerdown', 0)
    const overlay = () => document.querySelector('[data-panel-connection-drag]')!
    fire(overlay(), 'pointermove', at(areaIn))
    expect(view.getState().emphasis['connection-drag']?.ids).toEqual(['area:a:in'])
    expect(q('[data-canvas-area-id="a"]')!.dataset.emphasis).toBeUndefined()
    expect(ends.filter((el) => el.querySelector('span')?.className.includes('scale-125 border-focus')).map((el) => el.dataset.relationEnd)).toContain(areaIn)
    fire(overlay(), 'pointerup', at(areaIn))
    expect(Object.values(documentStoreFor(WS)!.getSnapshot().relations)).toMatchObject([{ from: { kind: 'skill', id: 's' }, to: { kind: 'area', id: 'a', port: 'in' } }])
    expect(view.getState().emphasis['connection-drag']).toBeUndefined()
  } finally { relations.uninstall() }
})
