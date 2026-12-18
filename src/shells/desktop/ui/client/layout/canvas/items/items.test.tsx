import React, { act } from 'react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { installClientUi } from '@kernel/interaction'
import { ContextMenuHost, showContextMenu } from '../../../../kernel/interaction'
import { clientStateFor, documentStoreFor } from '@client/document'
import { createClientIdentity, installClientIdentity } from '@client/connections'
import { applyOp, type DocChange, type WorkspaceDocument } from '@workspace/document/contract'
import { canvasDocument } from '../testing.canvas'
import { openTestDocument, testRelationHost } from '../testing'
import { createCanvasView, type CanvasViewStore } from '../store'
import { CanvasViewProvider } from '../context'
import { CANVAS_ITEM_MENU } from '../useCanvasInteraction'
import { AreasLayer } from './AreasLayer'
import { NotesLayer } from './NotesLayer'
import { SkillsLayer } from './SkillsLayer'
import { useSkillDrop } from './skillDrop'
import { SKILL_DRAG_TYPE, skillDragData } from '@workspace/skills/client'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { entry, installFakeSkills, workspaceSkill } from '../../../../../../../test/skillsRuntime'
import { addCanvasArea, addCanvasNote, addCanvasSkill } from './create'
import { RepositoryUiProvider } from '../../../../workspace/repository'
import { fakeHost, fakeVcs, installFakeRuntime } from '../../../../workspace/repository/testing'
import { useItemGesture } from './gesture'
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
  // The area's "⋯" opens the same menu as a right click on its header.
  await click(q('button[aria-label="Area menu"]')!)
  expect(rows().map((row) => row.textContent)).toEqual(['Rename', 'Review Changes', 'Remove Area'])
  await click(rows().at(-1)!)
  expect(snapshot().areas.a).toBeUndefined()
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

const skill = { id: 's', rect: rect(300, 300, 200, 40), name: 'pdf' }
const skillItem = () => q('[data-canvas-skill-id="s"]')!

it('shows the state of a skill and installs a missing one again', async () => {
  const fake = installFakeSkills(WS, { installed: [workspaceSkill('pdf')], index: [entry('cat/pdf', 'owner/repo', { name: 'PDF' })] })
  try {
    mount(seed({ kind: 'addSkill', canvasId: C, skill }))
    await act(async () => {})
    expect(skillItem().textContent).toBe('pdf')
    expect(skillItem().title).toBe('pdf\n\nAbout pdf')
    await openMenu('[data-canvas-skill-id="s"]')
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
    await openMenu('[data-canvas-skill-id="s"]')
    await click(rows().at(-1)!)
    expect(snapshot().skills).toEqual({})
    expect(fake.skills.uninstall).not.toHaveBeenCalled()
  } finally { fake.remove() }
})

it('puts skills in the view, clear of each other, and installs what is missing', () => {
  const fake = installFakeSkills(WS)
  try {
    mount(seed())
    const first = addCanvasSkill(WS, C, view, { name: 'pdf' })!
    const second = addCanvasSkill(WS, C, view, { name: 'docx', install: { id: 'cat/docx', name: 'docx', description: '', source: { repo: 'o/r', ref: 'main', path: '' } } })!
    expect(snapshot().skills[second].rect.origin.y).toBeGreaterThanOrEqual(snapshot().skills[first].rect.origin.y + 40)
    expect(fake.skills.install).toHaveBeenCalledTimes(1)
  } finally { fake.remove() }
})

it('drops a skill where it falls, or beside the agent it falls on, connected to it', () => {
  const fake = installFakeSkills(WS)
  const relations = testRelationHost({ definitions: [...PANEL_DEFINITIONS] })
  const canvasRef = { current: container }
  container.setAttribute('data-canvas-container', '')
  let drop!: ReturnType<typeof useSkillDrop>
  const Probe = () => { drop = useSkillDrop(WS, C, view, canvasRef); return <div data-node-id="n1" data-active-panel-id="agent" data-probe /> }
  try {
    mount(seed())
    const probes = document.createElement('div')
    container.append(probes)
    const probeRoot = createRoot(probes)
    act(() => probeRoot.render(<Probe />))
    q('[data-probe]')!.getBoundingClientRect = () => new DOMRect(100, 100, 100, 100)
    const event = (x: number, y: number, data = skillDragData(WS, { name: 'pdf' })) => ({
      clientX: x, clientY: y, preventDefault: vi.fn(), stopPropagation: vi.fn(),
      dataTransfer: { types: [SKILL_DRAG_TYPE], getData: () => data, dropEffect: '' },
    }) as never
    act(() => { drop.onDragOver(event(150, 150)) })
    expect(view.getState().emphasis['skill-drop']).toBeDefined()
    act(() => { drop.onDrop(event(800, 800), { x: 800, y: 800 }) })
    expect(Object.values(snapshot().skills)).toMatchObject([{ name: 'pdf', rect: { origin: { x: 800, y: 800 } } }])
    act(() => { drop.onDrop(event(150, 150), { x: 150, y: 150 }) })
    const [line] = Object.values(documentStoreFor(WS)!.getSnapshot().relations)
    expect(line).toMatchObject({ from: { kind: 'skill' }, to: { kind: 'panel', id: 'agent' } })
    expect(snapshot().skills[line.from.id].rect.origin).toEqual({ x: -200, y: 100 })
    act(() => { drop.onDrop(event(0, 0, skillDragData('other', { name: 'pdf' })), { x: 0, y: 0 }) })
    expect(Object.keys(snapshot().skills)).toHaveLength(2)
    act(() => probeRoot.unmount())
  } finally { fake.remove(); relations.uninstall() }
})
