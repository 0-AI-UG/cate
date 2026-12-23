// @vitest-environment jsdom
// The popups of a bar: one at a time, whatever keeps the open one.
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { ActionBar, ActionBarFlyout, useActionBarFlyout, type ActionBarFlyoutState } from './ActionBar'
import { HOVER_CLOSE_MS, HOVER_OPEN_MS } from './HoverIntent'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement
let root: Root
const flyouts: Record<string, ActionBarFlyoutState> = {}
const onOpenChange = vi.fn()

function Item({ name, enabled }: { name: string; enabled?: boolean }): JSX.Element {
  const flyout = flyouts[name] = useActionBarFlyout({ enabled })
  return (
    <div {...flyout.trigger} data-trigger={name}>
      <button onClick={flyout.show}>{name}</button>
      <ActionBarFlyout flyout={flyout}><div data-popup={name}><input /><span /></div></ActionBarFlyout>
    </div>
  )
}

const render = (props: { vertical?: boolean; enabled?: boolean } = {}) => act(() => root.render(
  <ActionBar vertical={props.vertical} onOpenChange={onOpenChange}><Item name="a" enabled={props.enabled} /><Item name="b" /></ActionBar>,
))
const popups = () => [...document.querySelectorAll<HTMLElement>('[data-popup]')].map((el) => el.dataset.popup)
const popup = (name: string) => document.querySelector<HTMLElement>(`[data-popup="${name}"]`)!
const trigger = (name: string) => document.querySelector<HTMLElement>(`[data-trigger="${name}"]`)!
const wait = (ms: number) => act(() => { vi.advanceTimersByTime(ms) })
const enter = (el: Element) => act(() => { el.dispatchEvent(new MouseEvent('mouseover', { bubbles: true, relatedTarget: document.body })) })
const leave = (el: Element, init: MouseEventInit = {}) => act(() => { el.dispatchEvent(new MouseEvent('mouseout', { bubbles: true, relatedTarget: document.body, ...init })) })
const rest = (name: string) => { enter(trigger(name)); wait(HOVER_OPEN_MS + 1) }
const press = (el: Element) => act(() => { el.dispatchEvent(new MouseEvent('mousedown', { bubbles: true })) })

beforeEach(() => {
  vi.useFakeTimers()
  onOpenChange.mockClear()
  host = document.createElement('div')
  document.body.append(host)
  root = createRoot(host)
})
afterEach(() => { act(() => root.unmount()); host.remove(); vi.useRealTimers() })

it('opens on rest and closes after leaving both, telling the bar', () => {
  render()
  rest('a')
  expect(popups()).toEqual(['a'])
  expect(onOpenChange).toHaveBeenLastCalledWith(true)
  leave(trigger('a'))
  enter(popup('a'))
  wait(HOVER_CLOSE_MS * 3)
  expect(popups()).toEqual(['a'])
  leave(popup('a'))
  wait(HOVER_CLOSE_MS + 1)
  expect(onOpenChange).toHaveBeenLastCalledWith(false)
  wait(300)
  expect(popups()).toEqual([])
})

it.each([false, true])('replaces a pinned popup with the next one, never drawing both (vertical: %s)', (vertical) => {
  render({ vertical })
  act(() => trigger('a').querySelector('button')!.click())
  act(() => flyouts.a.pin(true))
  leave(trigger('a'))
  wait(1000)
  expect(popups()).toEqual(['a'])
  rest('b')
  expect(popups()).toEqual(['b'])
  expect(onOpenChange.mock.calls).toEqual([[false], [true]])
  // Opened again it is not pinned any more.
  rest('a')
  leave(trigger('a'))
  wait(1000)
  wait(300)
  expect(popups()).toEqual([])
})

it('stays while a field in it has the focus, and closes on a press outside or Escape', () => {
  render()
  rest('a')
  act(() => popup('a').querySelector('input')!.focus())
  leave(trigger('a'))
  wait(1000)
  expect(popups()).toEqual(['a'])
  press(popup('a'))
  expect(popups()).toEqual(['a'])
  press(document.body)
  wait(300)
  expect(popups()).toEqual([])
  rest('b')
  act(() => { document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })) })
  wait(300)
  expect(popups()).toEqual([])
})

it('held, it outlasts a press outside, but not another popup', () => {
  render()
  rest('a')
  act(() => flyouts.a.hold(true))
  press(document.body)
  wait(300)
  expect(popups()).toEqual(['a'])
  rest('b')
  expect(popups()).toEqual(['b'])
})

it('closes a pinned popup something is dragged out of, not one whose text is selected', () => {
  render()
  rest('a')
  act(() => flyouts.a.pin(true))
  press(popup('a').querySelector('input')!)
  leave(popup('a'), { buttons: 1 })
  wait(1000)
  expect(popups()).toEqual(['a'])
  press(popup('a').querySelector('span')!)
  leave(popup('a'), { buttons: 1 })
  wait(300)
  expect(popups()).toEqual([])
})

it('closes with its button disabled', () => {
  render()
  rest('a')
  render({ enabled: false })
  expect(onOpenChange).toHaveBeenLastCalledWith(false)
  wait(300)
  rest('a')
  expect(popups()).toEqual([])
})
