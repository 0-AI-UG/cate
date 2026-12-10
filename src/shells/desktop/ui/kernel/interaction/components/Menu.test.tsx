// The keys every menu gets from `MenuList` without its caller setting any.
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { declareActions, installShortcutRegistry, createMemoryShortcutRegistry, shortcutRegistry } from '@kernel/interaction'
import { displayString, storedShortcut } from '@kernel/interaction/contract'
import { isMacKeyboard } from '../platform'
import { MenuButton, MenuList, type MenuEntry } from './Menu'
import { DropdownSelect } from './DropdownSelect'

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

describe('MenuButton', () => {
  it('opens focused, picks by digit, and gives focus back to its button', () => {
    const pick = vi.fn()
    act(() => root.render(<MenuButton label="More" className="" entries={ENTRIES} onPick={pick}>More</MenuButton>))
    const button = host.querySelector('button')!
    act(() => button.click())
    expect(document.activeElement?.getAttribute('aria-label')).toBe('More')
    expect(document.activeElement?.getAttribute('role')).toBe('menu')
    press('3')
    expect(pick).toHaveBeenCalledWith('d')
    expect(document.querySelector('[role="menu"]')).toBeNull()
    expect(document.activeElement).toBe(button)
  })

  it('closes on Escape and on Tab', () => {
    act(() => root.render(<MenuButton label="More" className="" entries={ENTRIES} onPick={vi.fn()}>More</MenuButton>))
    const button = host.querySelector('button')!
    act(() => button.click())
    press('Escape')
    expect(document.querySelector('[role="menu"]')).toBeNull()
    expect(document.activeElement).toBe(button)
    act(() => button.click())
    press('Tab')
    expect(document.querySelector('[role="menu"]')).toBeNull()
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
