// @vitest-environment jsdom
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { ContextMenuHost, showContextMenu } from './ContextMenu'
import { HOVER_CLOSE_MS, useHoverIntent, type HoverIntent } from './HoverIntent'
import { withinLayer } from './layerOwnership'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement
let root: Root
let hover!: HoverIntent
let close: ReturnType<typeof vi.fn<() => void>>

/** A hover-opened flyout with a "⋯" inside, and the app's context menu host. */
function Harness(): JSX.Element {
  hover = useHoverIntent({ open: () => {}, close })
  return <>
    <div data-testid="flyout" onMouseEnter={hover.enter} onMouseLeave={hover.leave}>
      <button data-testid="more">⋯</button>
    </div>
    <ContextMenuHost />
  </>
}

const flyout = () => document.querySelector<HTMLElement>('[data-testid="flyout"]')!
const more = () => document.querySelector<HTMLElement>('[data-testid="more"]')!
const menu = () => document.querySelector<HTMLElement>('[data-context-menu]')

beforeEach(() => {
  vi.useFakeTimers()
  close = vi.fn<() => void>()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  act(() => root.render(<Harness />))
  // jsdom has no layout: the "⋯" is what sits under any anchor.
  document.elementFromPoint = () => more()
})
afterEach(() => {
  act(() => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })) })
  act(() => root.unmount())
  host.remove()
  vi.useRealTimers()
})

function openMenu(): Promise<string | null> {
  let result!: Promise<string | null>
  act(() => { result = showContextMenu([{ id: 'rename', label: 'Rename' }], { anchor: { left: 0, top: 0, right: 10, bottom: 10 } }) })
  return result
}

const leave = () => act(() => {
  hover.leave({ currentTarget: flyout() })
  vi.advanceTimersByTime(HOVER_CLOSE_MS + 1)
})

it('counts a menu opened from inside a layer as part of it', () => {
  void openMenu()
  expect(withinLayer(flyout(), menu())).toBe(true)
  expect(withinLayer(flyout(), document.body)).toBe(false)
})

it('keeps a hover flyout open while its own menu is open, and closes on the next leave', async () => {
  const result = openMenu()
  leave()
  expect(close).not.toHaveBeenCalled()

  act(() => { menu()!.querySelector<HTMLElement>('[role^="menuitem"]')!.click() })
  expect(await result).toBe('rename')
  expect(close).not.toHaveBeenCalled()

  leave()
  expect(close).toHaveBeenCalledTimes(1)
})
