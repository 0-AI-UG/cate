// @vitest-environment jsdom
// A confirm opened from a hover menu or a popover keeps it open: moving into
// the dialog is not leaving, and pressing in it is not pressing outside.
import { act, useRef } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { HOVER_CLOSE_MS, HOVER_OPEN_MS, useHoverIntent, type HoverIntent } from './HoverIntent'
import { MessageDialogHost, showMessage } from './MessageDialog'
import { useDismissableLayer } from './Popover'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement
let root: Root
let hover!: HoverIntent
let close: ReturnType<typeof vi.fn<() => void>>
let dismiss: ReturnType<typeof vi.fn<() => void>>

function Harness(): JSX.Element {
  hover = useHoverIntent({ open: () => {}, close })
  const content = useRef<HTMLDivElement>(null)
  useDismissableLayer({ open: true, contentRef: content, onDismiss: dismiss })
  return <>
    <div data-testid="menu" ref={content} onMouseEnter={hover.enter} onMouseLeave={hover.leave} />
    <MessageDialogHost />
  </>
}

const menu = () => document.querySelector<HTMLElement>('[data-testid="menu"]')!
const dialog = () => document.querySelector<HTMLElement>('[role="dialog"]')

beforeEach(() => {
  vi.useFakeTimers()
  close = vi.fn<() => void>()
  dismiss = vi.fn<() => void>()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  act(() => root.render(<Harness />))
  act(() => {
    hover.enter({ currentTarget: menu() })
    vi.advanceTimersByTime(HOVER_OPEN_MS + 1)
  })
})
afterEach(() => {
  act(() => root.unmount())
  host.remove()
  vi.useRealTimers()
})

function confirm(): Promise<number> {
  let answer!: Promise<number>
  act(() => { answer = showMessage({ message: 'Discard?', buttons: ['Discard', 'Cancel'] }) })
  return answer
}

it('keeps a hover menu open while its confirm is up, and closes it after', async () => {
  const answer = confirm()
  act(() => {
    hover.leave({ currentTarget: menu() })
    vi.advanceTimersByTime(HOVER_CLOSE_MS * 5)
  })
  expect(close).not.toHaveBeenCalled()

  act(() => { dialog()!.querySelector('button')!.click() })
  await expect(answer).resolves.toBe(0)
  act(() => { vi.advanceTimersByTime(HOVER_CLOSE_MS + 1) })
  expect(close).toHaveBeenCalledTimes(1)
})

it('keeps a hover menu open after its confirm when the pointer is back on it, until it leaves', async () => {
  const answer = confirm()
  act(() => {
    hover.leave({ currentTarget: menu() })
    vi.advanceTimersByTime(HOVER_CLOSE_MS * 2)
  })
  // jsdom has no pointer: say it rests on the menu.
  const matches = menu().matches.bind(menu())
  menu().matches = (selector: string) => selector === ':hover' || matches(selector)
  act(() => { dialog()!.querySelector('button')!.click() })
  await expect(answer).resolves.toBe(0)
  act(() => { vi.advanceTimersByTime(HOVER_CLOSE_MS * 5) })
  expect(close).not.toHaveBeenCalled()

  act(() => {
    hover.leave({ currentTarget: menu() })
    vi.advanceTimersByTime(HOVER_CLOSE_MS + 1)
  })
  expect(close).toHaveBeenCalledTimes(1)
})

it('does not dismiss a popover when its confirm is pressed', async () => {
  const answer = confirm()
  const button = dialog()!.querySelector('button')!
  act(() => {
    button.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))
    button.click()
  })
  await expect(answer).resolves.toBe(0)
  expect(dismiss).not.toHaveBeenCalled()

  act(() => { document.body.dispatchEvent(new MouseEvent('mousedown', { bubbles: true })) })
  expect(dismiss).toHaveBeenCalledTimes(1)
})
