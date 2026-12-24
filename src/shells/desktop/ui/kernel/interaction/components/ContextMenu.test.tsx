// @vitest-environment jsdom
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { ContextMenuHost, menuPosition, showContextMenu, showMenu } from './ContextMenu'
import { acceleratorLabel } from './Menu'
import { ListDialog } from './Modal'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement
let root: Root
beforeEach(() => {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  act(() => root.render(<ContextMenuHost />))
})
afterEach(() => { act(() => root.unmount()); host.remove() })

const row = (text: string) => [...document.querySelectorAll<HTMLElement>('[role^="menuitem"]')].find((el) => el.textContent?.includes(text))!
const click = (el: Element) => act(() => { el.dispatchEvent(new MouseEvent('click', { bubbles: true })) })

it('resolves with the picked id and ignores disabled rows', async () => {
  let result!: Promise<string | null>
  act(() => { result = showContextMenu([{ id: 'copy', label: 'Copy', accelerator: 'Cmd+C' }, { type: 'separator' }, { id: 'gone', label: 'Delete', enabled: false }]) })
  expect(document.querySelector('[role="menu"]')).not.toBeNull()
  click(row('Delete'))
  expect(document.querySelector('[role="menu"]')).not.toBeNull()
  click(row('Copy'))
  expect(await result).toBe('copy')
  expect(document.querySelector('[role="menu"]')).toBeNull()
})

it('resolves null on Escape and opens a submenu on hover', async () => {
  let result!: Promise<string | null>
  act(() => { result = showContextMenu([{ label: 'New', submenu: [{ id: 'new:file', label: 'File' }] }]) })
  act(() => { row('New').dispatchEvent(new MouseEvent('mouseover', { bubbles: true })) })
  expect(row('File')).toBeTruthy()
  act(() => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })) })
  expect(await result).toBeNull()
})

it('dismisses only the menu that owns the aborted signal', async () => {
  const first = new AbortController()
  const second = new AbortController()
  let firstResult!: Promise<string | null>
  let secondResult!: Promise<string | null>
  act(() => { firstResult = showContextMenu([{ id: 'copy', label: 'Copy' }], { signal: first.signal }) })
  act(() => { secondResult = showContextMenu([{ id: 'paste', label: 'Paste' }], { signal: second.signal }) })
  expect(await firstResult).toBeNull()
  act(() => first.abort())
  expect(row('Paste')).toBeTruthy()
  act(() => second.abort())
  expect(await secondResult).toBeNull()
  expect(document.querySelector('[role="menu"]')).toBeNull()
})

it('draws accelerators with key symbols on a Mac and named keys elsewhere', () => {
  expect(acceleratorLabel('CmdOrCtrl+Shift+v', true)).toBe('⌘⇧V')
  expect(acceleratorLabel('CmdOrCtrl+Shift+v', false)).toBe('Ctrl+Shift+V')
  expect(acceleratorLabel('Backspace', true)).toBe('⌫')
  expect(acceleratorLabel('Backspace', false)).toBe('Backspace')
})

it('Escape closes a menu opened over a dialog before the dialog', async () => {
  const closeDialog = vi.fn()
  act(() => root.render(<><ListDialog title="Dialog" ariaLabel="Dialog" onClose={closeDialog}><button type="button">Row</button></ListDialog><ContextMenuHost /></>))
  let result!: Promise<string | null>
  act(() => { result = showContextMenu([{ id: 'copy', label: 'Copy' }]) })
  const escape = () => act(() => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })) })
  escape()
  expect(await result).toBeNull()
  expect(closeDialog).not.toHaveBeenCalled()
  escape()
  expect(closeDialog).toHaveBeenCalledOnce()
})

it('places an anchored menu under its control, above it when there is no room below', () => {
  expect(menuPosition({ x: 0, y: 0, anchor: { left: 100, top: 50, right: 130, bottom: 70 } }, { width: 200, height: 100 })).toEqual({ left: 100, top: 74 })
  const low = { left: 100, top: innerHeight - 40, right: 130, bottom: innerHeight - 20 }
  expect(menuPosition({ x: 0, y: 0, anchor: low }, { width: 200, height: 100 })).toEqual({ left: 100, top: innerHeight - 144 })
  const right = { left: innerWidth - 20, top: 50, right: innerWidth - 4, bottom: 70 }
  expect(menuPosition({ x: 0, y: 0, anchor: right }, { width: 200, height: 100 }).left).toBe(innerWidth - 208)
  expect(menuPosition({ x: 40, y: 60 }, { width: 200, height: 100 })).toEqual({ left: 40, top: 60 })
})

it('toggles closed when opened again at the same anchor, and gives focus back', async () => {
  const button = document.body.appendChild(document.createElement('button'))
  button.focus()
  const anchor = { left: 10, top: 10, right: 40, bottom: 30 }
  let first!: Promise<string | null>
  act(() => { first = showContextMenu([{ id: 'copy', label: 'Copy' }], { anchor }) })
  expect(document.activeElement?.getAttribute('role')).toBe('menu')
  // A press on the button does not dismiss: its click toggles.
  act(() => { document.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, clientX: 20, clientY: 20 })) })
  expect(document.querySelector('[role="menu"]')).not.toBeNull()
  let second!: Promise<string | null>
  act(() => { second = showContextMenu([{ id: 'copy', label: 'Copy' }], { anchor: { ...anchor } }) })
  expect(await first).toBeNull()
  expect(await second).toBeNull()
  expect(document.querySelector('[role="menu"]')).toBeNull()
  expect(document.activeElement).toBe(button)
  button.remove()
})

it('Tab in a field of the menu goes on instead of closing it', async () => {
  await act(async () => { void showMenu([{ type: 'custom', key: 'field', node: <input aria-label="Size" /> }]) })
  const field = document.querySelector<HTMLInputElement>('[data-context-menu] input')!
  field.focus()
  act(() => { field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true })) })
  expect(document.querySelector('[data-context-menu]')).not.toBeNull()
})
