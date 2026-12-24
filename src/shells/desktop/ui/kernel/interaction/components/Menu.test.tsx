// The keys every menu gets from `MenuList` without its caller setting any.
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { declareActions, installShortcutRegistry, createMemoryShortcutRegistry, shortcutRegistry } from '@kernel/interaction'
import { displayString, storedShortcut } from '@kernel/interaction/contract'
import { isMacKeyboard } from '../platform'
import { MenuList, type MenuEntry } from './Menu'
import { MenuButton } from './MenuButton'
import { ContextMenuHost } from './ContextMenu'
import { DropdownSelect } from './DropdownSelect'
import { NumberInput } from './Field'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const RELOAD = storedShortcut('r', { command: true })
const undeclare = declareActions({ 'test.reload': { title: 'Reload', key: RELOAD } })
afterAll(undeclare)

let host: HTMLDivElement
let root: Root
beforeEach(() => {
  installShortcutRegistry(createMemoryShortcutRegistry())
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
})
afterEach(() => { act(() => root.unmount()); host.remove() })

const press = (key: string, target: Element = document.activeElement!) => {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })
  act(() => { target.dispatchEvent(event) })
  return event
}
const rows = (scope: ParentNode = document) => [...scope.querySelectorAll<HTMLElement>('[data-list-row]')]
const chips = (scope: ParentNode = document) => rows(scope).map((row) => row.dataset.key ?? '-')
const active = (scope: ParentNode = document) => scope.querySelector('[data-list-row][aria-selected="true"]')?.textContent ?? null

const ENTRIES: MenuEntry[] = [
  { id: 'a', label: 'Alpha' },
  { id: 'b', label: 'Beta', enabled: false },
  { type: 'separator' },
  { type: 'custom', key: 'note', node: <input aria-label="Note" /> },
  { id: 'c', label: 'Gamma' },
  { id: 'd', label: 'Delta' },
]

describe('MenuList keys', () => {
  it('numbers the enabled rows by itself and picks one by its digit', () => {
    const pick = vi.fn()
    act(() => root.render(<MenuList entries={ENTRIES} onPick={pick} label="Test" />))
    expect(document.activeElement?.getAttribute('role')).toBe('menu')
    expect(chips()).toEqual(['1', '-', '2', '3'])
    press('2')
    expect(pick).toHaveBeenCalledWith('c')
    press('9')
    expect(pick).toHaveBeenCalledTimes(1)
  })

  it('moves with the arrows, skipping disabled rows, and picks with Enter', () => {
    const pick = vi.fn()
    act(() => root.render(<MenuList entries={ENTRIES} onPick={pick} label="Test" />))
    expect(active()).toBeNull()
    press('ArrowDown')
    expect(active()).toBe('Alpha')
    press('ArrowDown')
    expect(active()).toBe('Gamma')
    press('End')
    expect(active()).toBe('Delta')
    press('ArrowDown')
    expect(active()).toBe('Alpha')
    press('ArrowUp'); press('Enter')
    expect(pick).toHaveBeenCalledWith('d')
  })

  it('flips a switch row by its digit, Enter or a click, and keeps its keys', () => {
    const pick = vi.fn()
    const render = (on: boolean) => act(() => root.render(<MenuList entries={[...ENTRIES, { type: 'separator' }, { id: 's', label: 'Screen', switched: on }]} onPick={pick} label="Test" />))
    render(false)
    const row = () => rows().at(-1)!
    expect(row().getAttribute('role')).toBe('menuitemcheckbox')
    expect(row().getAttribute('aria-checked')).toBe('false')
    expect(chips()).toEqual(['1', '-', '2', '3', '4'])
    press('4')
    expect(pick.mock.calls).toEqual([['s']])
    render(true)
    expect(row().getAttribute('aria-checked')).toBe('true')
    // The list still has focus, the row is still active and its digit still flips it.
    expect(document.activeElement?.getAttribute('role')).toBe('menu')
    expect(active()).toBe('Screen')
    expect(chips()).toEqual(['1', '-', '2', '3', '4'])
    press('4'); press('Enter')
    act(() => row().click())
    expect(pick.mock.calls).toEqual([['s'], ['s'], ['s'], ['s']])
  })

  it('opens from no row: ↑ goes to the last row', () => {
    act(() => root.render(<MenuList entries={ENTRIES} onPick={vi.fn()} label="Test" />))
    press('ArrowUp')
    expect(active()).toBe('Delta')
  })

  it('leaves digits typed into a field inside the menu alone', () => {
    const pick = vi.fn()
    act(() => root.render(<MenuList entries={ENTRIES} onPick={pick} label="Test" />))
    const field = document.querySelector<HTMLInputElement>('input[aria-label="Note"]')!
    act(() => field.focus())
    const event = press('1', field)
    expect(event.defaultPrevented).toBe(false)
    expect(pick).not.toHaveBeenCalled()
    // While a field has focus the rows draw no digits.
    expect(chips()).toEqual(['-', '-', '-', '-'])
  })

  it('a menu that opens on hover leaves focus where it is', () => {
    const outside = document.createElement('button')
    document.body.appendChild(outside)
    outside.focus()
    act(() => root.render(<MenuList entries={ENTRIES} onPick={vi.fn()} label="Test" autoFocus={false} />))
    expect(document.activeElement).toBe(outside)
    // Digits are drawn only while the list has focus (globals.css hides them
    // under an unfocused [data-menu-keys]).
    expect(document.querySelector('[role="menu"]')!.hasAttribute('data-menu-keys')).toBe(true)
    outside.remove()
  })

  it('shows the current key of the action a row runs, and follows an edit', () => {
    act(() => root.render(<MenuList entries={[{ id: 'reload', label: 'Reload', action: 'test.reload' }, { id: 'plain', label: 'Plain' }]} onPick={vi.fn()} label="Test" />))
    const label = (shortcut: typeof RELOAD) => displayString(shortcut, isMacKeyboard())
    expect(rows()[0].textContent).toContain(label(RELOAD))
    const edited = storedShortcut('e', { command: true, shift: true })
    act(() => shortcutRegistry().set('test.reload', edited))
    expect(rows()[0].textContent).toContain(label(edited))
    act(() => shortcutRegistry().clear('test.reload'))
    expect(rows()[0].textContent).toBe('Reload')
  })

  describe('a submenu opened by hovering its row', () => {
    const pick = vi.fn()
    const entries: MenuEntry[] = [
      { type: 'custom', key: 'name', node: <input aria-label="Name" /> },
      { id: 'open', label: 'Open' },
      { id: 'size', label: 'Size', submenu: [{ id: 'small', label: 'Small' }, { id: 'large', label: 'Large' }, { type: 'custom', key: 'exact', node: <NumberInput label="Exact" value={5} onChange={() => {}} /> }] },
      { id: 'more', label: 'More', submenu: [{ id: 'one', label: 'One' }, { id: 'two', label: 'Two' }] },
    ]
    const hover = (label: string) => act(() => { rows().find((row) => row.textContent === label)!.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })) })
    const submenu = () => document.querySelector<HTMLElement>('[data-menu-submenu] [role="menu"]')
    const parent = () => document.querySelector('[role="menu"][aria-label="File"]')
    beforeEach(() => { pick.mockClear(); act(() => root.render(<MenuList entries={entries} onPick={pick} label="File" />)) })

    it('has the keys at once, and its parent has them back when it closes', () => {
      hover('Size')
      expect(document.activeElement).toBe(submenu())
      expect(active(submenu()!)).toBeNull()
      hover('More')
      expect(submenu()!.getAttribute('aria-label')).toBe('More')
      expect(document.activeElement).toBe(submenu())
      hover('Open')
      expect(submenu()).toBeNull()
      expect(document.activeElement).toBe(parent())
      hover('Size')
      press('ArrowLeft')
      expect(submenu()).toBeNull()
      expect(document.activeElement).toBe(parent())
      hover('Size')
      press('2')
      expect(pick).toHaveBeenCalledExactlyOnceWith('large')
    })

    it('keeps them when its row is pressed, and after a field in it', () => {
      hover('Size')
      const row = rows().find((one) => one.textContent === 'Size')!
      for (let i = 0; i < 2; i++) {
        act(() => { row.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true })); row.click() })
        expect(document.activeElement).toBe(submenu())
      }
      act(() => submenu()!.querySelector('input')!.focus())
      press('Enter')
      expect(document.activeElement).toBe(submenu())
    })

    it('leaves them to a field someone is typing in', () => {
      const field = document.querySelector<HTMLElement>('input[aria-label="Name"]')!
      act(() => field.focus())
      hover('Size')
      expect(submenu()).not.toBeNull()
      expect(document.activeElement).toBe(field)
    })
  })

  it('opens a submenu with → and Enter, picks in it, and ← goes back', () => {
    const pick = vi.fn()
    const entries: MenuEntry[] = [
      { id: 'open', label: 'Open' },
      { id: 'recent', label: 'Recent', submenu: [{ id: 'recent:one', label: 'One' }, { id: 'recent:two', label: 'Two' }] },
    ]
    act(() => root.render(<MenuList entries={entries} onPick={pick} label="File" />))
    press('2')
    const submenu = document.querySelector<HTMLElement>('[data-menu-submenu] [role="menu"]')!
    expect(document.activeElement).toBe(submenu)
    expect(active(submenu)).toBe('One')
    expect(chips(submenu)).toEqual(['1', '2'])
    press('ArrowLeft')
    expect(document.querySelector('[data-menu-submenu]')).toBeNull()
    expect(document.activeElement?.getAttribute('aria-label')).toBe('File')
    press('ArrowDown'); press('ArrowDown'); press('ArrowRight')
    press('2')
    expect(pick).toHaveBeenCalledWith('recent:two')
  })
})

describe('a menu\'s focus', () => {
  it('is taken when the menu opens and given back where it was when it closes', () => {
    const before = document.createElement('textarea')
    document.body.append(before)
    before.focus()
    const pick = vi.fn()
    act(() => root.render(<MenuList label="Durations" entries={ENTRIES} onPick={pick} />))
    const list = host.querySelector<HTMLElement>('[role="menu"]')!
    expect(document.activeElement).toBe(list)
    press('1')
    expect(pick).toHaveBeenCalledWith('a')
    act(() => root.render(<></>))
    expect(document.activeElement).toBe(before)
    before.remove()
  })
})

describe('a press in a menu', () => {
  const pressOn = (element: Element) => {
    const event = new MouseEvent('mousedown', { bubbles: true, cancelable: true })
    act(() => { element.dispatchEvent(event) })
    return event.defaultPrevented
  }
  it('keeps the keys on the list, except on fields and things to drag', () => {
    const field = { current: null as HTMLInputElement | null }
    act(() => root.render(
      <MenuList
        label="Test"
        onPick={vi.fn()}
        typeInto={field}
        header={<input ref={(element) => { field.current = element }} data-list-field="" />}
        entries={[{ type: 'custom', key: 'zoom', node: <><button>+</button><span draggable>drag</span><input aria-label="Other" /></> }, { id: 'a', label: 'Alpha' }]}
        tail={[{ id: 'back', label: 'Back' }]}
      />,
    ))
    const list = host.querySelector<HTMLElement>('[role="menu"]')!
    const plus = [...host.querySelectorAll('button')].find((b) => b.textContent === '+')!
    // Focus lost to the page comes back with the press.
    list.blur()
    expect(pressOn(plus)).toBe(true)
    expect(document.activeElement).toBe(list)
    expect(pressOn(host.querySelector('[draggable]')!)).toBe(false)
    expect(pressOn(host.querySelector('[aria-label="Other"]')!)).toBe(false)
    // The list's own search keeps the typing.
    act(() => field.current!.focus())
    expect(pressOn(plus)).toBe(true)
    expect(document.activeElement).toBe(field.current)
    // The tail's rows are rows like the others.
    expect([...host.querySelectorAll('[data-list-row]')].map((e) => e.textContent)).toEqual(['Alpha', 'Back'])
  })
})

describe('MenuButton', () => {
  const render = (props: Partial<Parameters<typeof MenuButton>[0]> = {}) => {
    act(() => root.render(<>
      <MenuButton label="More" className="" entries={ENTRIES} onPick={vi.fn()} {...props}>More</MenuButton>
      <ContextMenuHost />
    </>))
    return host.querySelector('button')!
  }
  const menu = () => document.querySelector('[data-context-menu] [role="menu"]')
  const click = async (button: HTMLButtonElement) => { button.focus(); await act(async () => { button.click() }) }

  it('opens the window\'s menu focused, picks by digit, and gives focus back to its button', async () => {
    const pick = vi.fn()
    const button = render({ onPick: pick })
    await click(button)
    expect(document.activeElement?.getAttribute('aria-label')).toBe('More')
    expect(document.activeElement?.getAttribute('role')).toBe('menu')
    expect(button.getAttribute('aria-expanded')).toBe('true')
    await act(async () => { press('3') })
    expect(pick).toHaveBeenCalledWith('d')
    expect(menu()).toBeNull()
    expect(document.activeElement).toBe(button)
    expect(button.getAttribute('aria-expanded')).toBe('false')
  })

  it('closes on Escape, on Tab, and on a second click', async () => {
    const button = render()
    await click(button)
    await act(async () => { press('Escape') })
    expect(menu()).toBeNull()
    expect(document.activeElement).toBe(button)
    await click(button)
    await act(async () => { press('Tab') })
    expect(menu()).toBeNull()
    await click(button)
    await click(button)
    expect(menu()).toBeNull()
  })

  it('runs its click instead and opens the menu on a right click', async () => {
    const onClick = vi.fn()
    const pick = vi.fn()
    const button = render({ onClick, onPick: pick })
    await click(button)
    expect(onClick).toHaveBeenCalledOnce()
    expect(menu()).toBeNull()
    const event = new MouseEvent('contextmenu', { bubbles: true, cancelable: true })
    await act(async () => { button.dispatchEvent(event) })
    expect(event.defaultPrevented).toBe(true)
    expect(menu()).not.toBeNull()
    await act(async () => { press('1') })
    expect(pick).toHaveBeenCalledWith('a')
  })

  it('has no menu on a right click without its own click', async () => {
    const button = render()
    await act(async () => { button.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })) })
    expect(menu()).toBeNull()
  })
})

describe('DropdownSelect keys', () => {
  const options = [{ value: 'a', label: 'Alpha' }, { value: 'b', label: 'Beta' }, { value: 'c', label: 'Gamma' }]

  it('picks an option by its digit', () => {
    const change = vi.fn()
    act(() => root.render(<DropdownSelect label="Mode" value="a" options={options} onChange={change} />))
    act(() => host.querySelector('button')!.click())
    expect(chips()).toEqual(['1', '2', '3'])
    press('3')
    expect(change).toHaveBeenCalledWith('c')
  })

  it('keeps focus on the list, numbered, and sends typing to its search; the arrows there move the list', () => {
    const change = vi.fn()
    act(() => root.render(<DropdownSelect label="Mode" value="a" options={options} onChange={change} searchable />))
    act(() => host.querySelector('button')!.click())
    const search = document.querySelector<HTMLInputElement>('input[role="combobox"]')!
    expect(chips()).toEqual(['1', '2', '3'])
    press('x')
    expect(document.activeElement).toBe(search)
    // In the search the digits are typed.
    expect(press('2', search).defaultPrevented).toBe(false)
    expect(chips()).toEqual(['-', '-', '-'])
    press('ArrowDown', search)
    expect(document.activeElement).not.toBe(search)
    press('Enter')
    expect(change).toHaveBeenCalledWith('b')
  })
})
