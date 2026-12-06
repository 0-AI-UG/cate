import { act } from 'react'
import { createPortal } from 'react-dom'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { useListNavigation, type ListNavigationOptions } from './listNavigation'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement
let root: Root
beforeEach(() => { host = document.createElement('div'); document.body.appendChild(host); root = createRoot(host) })
afterEach(() => { act(() => root.unmount()); host.remove() })

const ROWS = ['a', 'b', 'c', 'd']

function List({ options, field = false, popover = false }: { options: Omit<ListNavigationOptions, 'count'> & { count?: number }; field?: boolean; popover?: boolean }) {
  const nav = useListNavigation({ count: ROWS.length, ...options })
  return (
    <div role="listbox" tabIndex={0} onKeyDown={nav.onKeyDown}>
      {field && <input aria-label="Name" {...nav.fieldProps} />}
      <input aria-label="Other" />
      <button type="button">Crumb</button>
      {ROWS.map((row, i) => <button key={row} type="button" {...nav.rowProps(i)}>{row}</button>)}
      {popover && createPortal(<button type="button" aria-label="In popover" />, document.body)}
      <p data-testid="hints">{nav.hints.map((hint) => `${hint.keys.join('')} ${hint.label}`).join(' | ')}</p>
    </div>
  )
}

function render(options: Omit<ListNavigationOptions, 'count'>, extra: { field?: boolean; popover?: boolean } = {}) {
  act(() => root.render(<List options={options} {...extra} />))
  const list = host.querySelector<HTMLElement>('[role="listbox"]')!
  list.focus()
  return list
}

const press = (target: Element, key: string, init: KeyboardEventInit = {}) => {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init })
  act(() => { target.dispatchEvent(event) })
  return event
}
const active = () => host.querySelector('[aria-selected="true"]')?.textContent
const hints = () => host.querySelector('[data-testid="hints"]')!.textContent
const keys = () => [...host.querySelectorAll<HTMLElement>('[data-list-row]')].map((row) => row.dataset.key)

describe('useListNavigation', () => {
  it('types into its field from the list, digits aside, and the arrows in it hand focus back', () => {
    const typeInto = { current: null as HTMLInputElement | null }
    const onPick = vi.fn()
    const list = render({ onPick, typeInto })
    typeInto.current = host.querySelector<HTMLInputElement>('input[aria-label="Other"]')
    expect(keys()).toEqual(['1', '2', '3', '4'])
    press(list, '2')
    expect(onPick).toHaveBeenLastCalledWith(1)
    expect(press(list, 'x').defaultPrevented).toBe(false)
    expect(document.activeElement).toBe(typeInto.current)
    press(list, 'X', { shiftKey: true })
    expect(document.activeElement).toBe(typeInto.current)
    act(() => list.focus())
    press(list, 'X', { shiftKey: true })
    expect(document.activeElement).toBe(typeInto.current)
    typeInto.current!.setAttribute('data-list-field', '')
    press(typeInto.current!, 'ArrowDown')
    expect(document.activeElement).toBe(list)
    expect(active()).toBe('c')
  })

  it('wraps by default, skipping disabled rows, and jumps with Home and End', () => {
    const list = render({ onPick: vi.fn(), isEnabled: (i) => i !== 1 && i !== 3 })
    expect(active()).toBe('a')
    press(list, 'ArrowDown')
    expect(active()).toBe('c')
    press(list, 'ArrowDown')
    expect(active()).toBe('a')
    press(list, 'ArrowUp')
    expect(active()).toBe('c')
    press(list, 'Home')
    expect(active()).toBe('a')
    press(list, 'End')
    expect(active()).toBe('c')
  })

  it('stays at the ends when it does not wrap', () => {
    const list = render({ onPick: vi.fn(), wrap: false })
    press(list, 'ArrowUp')
    expect(active()).toBe('a')
    press(list, 'End')
    press(list, 'ArrowDown')
    expect(active()).toBe('d')
  })

  it('picks the active row on Enter and the nth enabled row on a digit', () => {
    const onPick = vi.fn()
    const list = render({ onPick, isEnabled: (i) => i !== 1 })
    expect(keys()).toEqual(['1', undefined, '2', '3'])
    press(list, 'Enter')
    expect(onPick).toHaveBeenLastCalledWith(0)
    press(list, '2')
    expect(onPick).toHaveBeenLastCalledWith(2)
    expect(active()).toBe('c')
    // No row 4 (three enabled), and no digits under a modifier.
    press(list, '4')
    press(list, '1', { metaKey: true })
    expect(onPick).toHaveBeenCalledTimes(2)
  })

  it('never picks a disabled row, by click or key', () => {
    const onPick = vi.fn()
    const list = render({ onPick, isEnabled: (i) => i !== 0, initial: 0 })
    press(list, 'Enter')
    act(() => (host.querySelector('[data-list-row]') as HTMLButtonElement).click())
    expect(onPick).not.toHaveBeenCalled()
  })

  it('hints only the keys that work', () => {
    render({ onPick: vi.fn(), extraHints: [{ keys: ['→'], label: 'Open' }] })
    expect(hints()).toBe('↑↓ Navigate | Enter Select | 1–4 Pick | → Open')
    render({ onPick: vi.fn(), numbered: false, pickLabel: 'Run' })
    expect(hints()).toBe('↑↓ Navigate | Enter Run')
    expect(keys()).toEqual([undefined, undefined, undefined, undefined])
    render({ onPick: vi.fn(), isEnabled: (i) => i === 2 })
    // One row: nothing to move to, and Enter picks it without a digit.
    expect(hints()).toBe('Enter Select')
  })

  it('leaves a text field its keys, but a list field gives up ↑/↓/Enter and the digits hide', () => {
    const onPick = vi.fn()
    render({ onPick, onRight: vi.fn() }, { field: true })
    const other = host.querySelector<HTMLInputElement>('[aria-label="Other"]')!
    act(() => other.focus())
    expect(press(other, 'ArrowDown').defaultPrevented).toBe(false)
    expect(press(other, 'Enter').defaultPrevented).toBe(false)
    expect(onPick).not.toHaveBeenCalled()
    // Typing in a field: digits are text, so neither chips nor the hint show.
    expect(keys()).toEqual([undefined, undefined, undefined, undefined])
    expect(hints()).not.toContain('Pick')

    const name = host.querySelector<HTMLInputElement>('[aria-label="Name"]')!
    act(() => name.focus())
    press(name, 'ArrowDown')
    expect(active()).toBe('b')
    for (const key of ['1', 'Home', 'End', 'ArrowRight']) expect(press(name, key).defaultPrevented).toBe(false)
    expect(active()).toBe('b')
    press(name, 'Enter')
    expect(onPick).toHaveBeenCalledWith(1)
  })

  it('leaves other controls in the list their keys, and ignores keys from a portaled popover', () => {
    const onPick = vi.fn()
    render({ onPick }, { popover: true })
    press(host.querySelector('button')!, 'Enter')
    press(document.querySelector('[aria-label="In popover"]')!, 'Enter')
    expect(onPick).not.toHaveBeenCalled()
    // A row that took focus from a click still moves the list.
    const row = host.querySelector<HTMLElement>('[data-list-row]')!
    press(row, 'ArrowDown')
    expect(active()).toBe('b')
  })

  it('calls → and ← on the active row', () => {
    const onRight = vi.fn()
    const onLeft = vi.fn()
    const list = render({ onPick: vi.fn(), onRight, onLeft })
    press(list, 'ArrowDown')
    press(list, 'ArrowRight')
    press(list, 'ArrowLeft')
    expect(onRight).toHaveBeenCalledWith(1)
    expect(onLeft).toHaveBeenCalledWith(1)
  })
})

describe('useListNavigation in a long list', () => {
  const MANY = Array.from({ length: 12 }, (_, i) => `r${i}`)
  const ROW = 30
  function Long() {
    const nav = useListNavigation({ count: MANY.length, onPick: () => {} })
    return (
      <div role="listbox" tabIndex={0} onKeyDown={nav.onKeyDown} style={{ overflowY: 'auto' }}>
        {MANY.map((row, i) => <button key={row} type="button" data-row={i} {...nav.rowProps(i)}>{row}</button>)}
      </div>
    )
  }
  const numbered = () => [...host.querySelectorAll<HTMLElement>('[data-key]')].map((row) => `${row.dataset.key}:${row.textContent}`)

  it('numbers the rows in view, renumbers them on scroll and keeps the active row in view', () => {
    const scrolled: string[] = []
    // Layout: a 270px scroll area of 30px rows.
    const restore = [
      vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) { return this.getAttribute('role') === 'listbox' ? MANY.length * ROW : 0 }),
      vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) { return this.getAttribute('role') === 'listbox' ? 9 * ROW : 0 }),
      vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
        const list = host.querySelector<HTMLElement>('[role="listbox"]')!
        const top = this === list ? 0 : Number(this.dataset.row) * ROW - list.scrollTop
        return { top, bottom: top + ROW, left: 0, right: 0, width: 0, height: ROW, x: 0, y: top, toJSON: () => ({}) } as DOMRect
      }),
    ]
    HTMLElement.prototype.scrollIntoView = function (this: HTMLElement) { scrolled.push(this.textContent ?? '') }
    act(() => root.render(<Long />))
    const list = host.querySelector<HTMLElement>('[role="listbox"]')!
    list.focus()
    expect(numbered()[0]).toBe('1:r0')
    expect(numbered().at(-1)).toBe('9:r8')
    // Scrolled by two rows: r2 is the first in view, and 1.
    list.scrollTop = 2 * ROW
    act(() => { list.dispatchEvent(new Event('scroll')) })
    expect(numbered()[0]).toBe('1:r2')
    expect(numbered().at(-1)).toBe('9:r10')
    press(list, '1')
    expect(active()).toBe('r2')
    // The arrows keep the active row in view.
    press(list, 'ArrowDown')
    expect(scrolled.at(-1)).toBe('r3')
    // A row the pointer makes active is under it already: no scroll.
    const count = scrolled.length
    act(() => { host.querySelectorAll('button')[6].dispatchEvent(new MouseEvent('mousemove', { bubbles: true })) })
    expect(active()).toBe('r6')
    expect(scrolled.length).toBe(count)
    delete (HTMLElement.prototype as Partial<HTMLElement>).scrollIntoView
    restore.forEach((spy) => spy.mockRestore())
  })
})
