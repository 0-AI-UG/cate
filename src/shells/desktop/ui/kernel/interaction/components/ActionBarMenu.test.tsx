// @vitest-environment jsdom
// The rows of a bar's popup, one of which turns into a view and back.
import { act, useRef } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { ActionBar, ActionBarFlyout, useActionBarFlyout, type ActionBarFlyoutState } from './ActionBar'
import { ActionBarMenu } from './ActionBarMenu'
import { HOVER_CLOSE_MS, HOVER_OPEN_MS } from './HoverIntent'
import { useFocusWhileShown } from '../listNavigation'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement
let root: Root
let flyout: ActionBarFlyoutState
let pin: (on: boolean) => void
const onPick = vi.fn()

function View(): JSX.Element {
  const ref = useRef<HTMLDivElement>(null)
  useFocusWhileShown(ref, true)
  return <div data-view="" ref={ref} tabIndex={-1}><input /><p>content</p></div>
}

function Item(): JSX.Element {
  flyout = useActionBarFlyout()
  return (
    <div {...flyout.trigger} data-trigger="">
      <button onClick={flyout.show}>open</button>
      <ActionBarFlyout flyout={flyout}>
        <ActionBarMenu flyout={flyout} label="Things" onPick={onPick}
          views={[{ id: 'skills', label: 'Skills', render: (controls) => { pin = controls.pin; return <View /> } }]}
          entries={[{ id: 'note', label: 'Note' }, { id: 'area', label: 'Area' }]} />
      </ActionBarFlyout>
    </div>
  )
}

const rows = () => [...document.querySelectorAll<HTMLElement>('[role=menuitem]')].map((row) => row.querySelector('span')!.textContent)
const row = (name: string) => [...document.querySelectorAll<HTMLElement>('[role=menuitem]')].find((el) => el.textContent!.includes(name))!
const view = () => document.querySelector<HTMLElement>('[data-view]')
const trigger = () => document.querySelector<HTMLElement>('[data-trigger]')!
const wait = (ms: number) => act(() => { vi.advanceTimersByTime(ms) })
const point = (el: Element, init: MouseEventInit = {}) => act(() => { el.dispatchEvent(new MouseEvent('mouseover', { bubbles: true, relatedTarget: document.body, ...init })) })
const key = (value: string) => act(() => { document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: value, bubbles: true, cancelable: true })) })
const openView = () => { point(row('Skills')); wait(HOVER_OPEN_MS + 1) }

beforeEach(() => {
  vi.useFakeTimers()
  onPick.mockClear()
  host = document.createElement('div')
  document.body.append(host)
  root = createRoot(host)
  act(() => root.render(<ActionBar><Item /></ActionBar>))
  point(trigger())
  wait(HOVER_OPEN_MS + 1)
})
afterEach(() => { act(() => root.unmount()); host.remove(); vi.useRealTimers() })

it('turns a row into its view while the pointer is on it, and back on another row', () => {
  expect(rows()).toEqual(['Skills', 'Note', 'Area'])
  point(row('Skills'))
  expect(view()).toBeNull()
  wait(HOVER_OPEN_MS + 1)
  expect(view()).not.toBeNull()
  expect(rows()).toEqual(['Note', 'Area'])
  point(view()!.querySelector('p')!)
  wait(1000)
  expect(view()).not.toBeNull()
  point(row('Note'))
  wait(HOVER_CLOSE_MS + 1)
  expect(view()).toBeNull()
  expect(rows()).toEqual(['Skills', 'Note', 'Area'])
})

it('passing over the row on the way to another opens nothing', () => {
  point(row('Skills'))
  wait(HOVER_OPEN_MS / 2)
  point(row('Note'))
  wait(1000)
  expect(view()).toBeNull()
})

it('crossing another row and coming back keeps the view', () => {
  openView()
  point(row('Note'))
  wait(HOVER_CLOSE_MS / 2)
  point(view()!)
  wait(1000)
  expect(view()).not.toBeNull()
})

it('goes back to the rows with the pointer on the button again', () => {
  openView()
  const button = trigger().querySelector('button')!
  act(() => { view()!.dispatchEvent(new MouseEvent('mouseout', { bubbles: true, relatedTarget: button })) })
  wait(1000)
  expect(view()).toBeNull()
  expect(rows()).toEqual(['Skills', 'Note', 'Area'])
})

it('stays while a field in the view has the focus, and while something is dragged out', () => {
  openView()
  point(row('Note'), { buttons: 1 })
  wait(1000)
  expect(view()).not.toBeNull()
  act(() => view()!.querySelector('input')!.focus())
  point(row('Area'))
  wait(1000)
  expect(view()).not.toBeNull()
})

it('a pinned view has the popup to itself until it lets go', () => {
  openView()
  act(() => pin(true))
  expect(rows()).toEqual([])
  point(trigger().querySelector('button')!)
  wait(1000)
  expect(view()).not.toBeNull()
  act(() => pin(false))
  expect(rows()).toEqual(['Note', 'Area'])
  act(() => flyout.close())
  wait(300)
  act(() => flyout.show())
  expect(rows()).toEqual(['Skills', 'Note', 'Area'])
})

it('opens and leaves a view with the keys, which go to what is shown', () => {
  key('1')
  expect(document.activeElement).toBe(view())
  key('ArrowLeft')
  expect(view()).toBeNull()
  expect(document.activeElement!.getAttribute('role')).toBe('menu')
  key('2')
  expect(onPick).toHaveBeenCalledWith('note')
})
