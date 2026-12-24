import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { clientStateFor, documentStoreFor } from '@client/document'
import { createClientIdentity, installClientIdentity } from '@client/connections'
import { ActionBar } from '../../../kernel/interaction'
import { CanvasViewProvider } from './context'
import { NewItemButton } from './NewItemButton'
import { useItemGesture } from './items/gesture'
import { requestCanvasToolbarAction } from './toolbarAction'
import { registerNewItemView } from './toolbarItems'
import { createCanvasView, type CanvasViewStore } from './store'
import { openTestDocument } from './testing'
import { canvasDocument } from './testing.canvas'
;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const WS = 'ws-new-item'
const C = 'c1'
let host: HTMLDivElement
let root: Root
let detach: () => void
let view: CanvasViewStore

const canvas = () => documentStoreFor(WS)!.getSnapshot().canvases[C]
const rows = () => [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')]

function hover(): void {
  act(() => {
    host.querySelector('button')!.dispatchEvent(new MouseEvent('mouseover', { bubbles: true, relatedTarget: document.body }))
    vi.advanceTimersByTime(200)
  })
}

beforeEach(() => {
  vi.useFakeTimers()
  installClientIdentity(createClientIdentity({ device: { name: 'Anna', publicKey: 'FP' }, features: [] }))
  useItemGesture.setState({ editing: null })
  const doc = canvasDocument([{ nodeId: 'n1', panelId: 'p1', rect: { origin: { x: 100, y: 100 }, size: { width: 300, height: 200 } } }], C)
  detach = openTestDocument(WS, doc)
  view = createCanvasView({ workspaceId: WS, canvasId: C, document: documentStoreFor(WS)!, clientState: clientStateFor(WS), animate: false })
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  act(() => root.render(
    <CanvasViewProvider store={view}><ActionBar><NewItemButton workspaceId={WS} canvasId={C} canvasPanelId="cp" /></ActionBar></CanvasViewProvider>,
  ))
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  detach()
  installClientIdentity(null)
  vi.useRealTimers()
})

it('offers a note and an area on hover, and places a note to edit', () => {
  hover()
  expect(rows().map((row) => row.querySelector('span')?.textContent)).toEqual(['Note', 'Area'])
  act(() => rows()[0].click())
  expect(view.getState().pendingPlacement?.subject).toEqual({ kind: 'note' })
  act(() => { view.getState().pickPlacementSpot(0) })
  const [note] = Object.values(canvas().notes)
  expect(useItemGesture.getState().editing).toEqual({ kind: 'note', id: note.id })
  act(() => vi.advanceTimersByTime(500))
  expect(rows()).toEqual([])
})

it('puts an area around the selected panels, and says so', () => {
  act(() => view.getState().selectNodes(['n1']))
  hover()
  expect(rows()[1].textContent).toContain('Area around selection')
  act(() => rows()[1].click())
  const [area] = Object.values(canvas().areas)
  expect(area.rect.origin.x).toBeLessThan(100)
  expect(area.rect.origin.x + area.rect.size.width).toBeGreaterThan(400)
  expect(useItemGesture.getState().editing).toEqual({ kind: 'area', id: area.id })
})

it('opens what a module added at its shortcut, with a note and an area still under it', () => {
  let stop!: () => void
  act(() => { stop = registerNewItemView({ id: 'skills', label: 'Skills', action: 'openSkillsMenu', Component: ({ workspaceId }) => <div data-skills="">{workspaceId}</div> }) })
  hover()
  expect(rows().map((row) => row.querySelector('span')?.textContent)).toEqual(['Skills', 'Note', 'Area'])
  act(() => requestCanvasToolbarAction('openSkillsMenu', 'other'))
  expect(document.querySelector('[data-skills]')).toBeNull()
  act(() => requestCanvasToolbarAction('openSkillsMenu', 'cp'))
  expect(document.querySelector('[data-skills]')!.textContent).toBe(WS)
  expect(rows().map((row) => row.querySelector('span')?.textContent)).toEqual(['Note', 'Area'])
  act(() => stop())
})
