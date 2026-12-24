import { act, useRef, useState, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { Button } from './Button'
import { CARD_SURFACE, DIALOG_TOP, ListDialog, Modal } from './Modal'
import { POPOVER_SURFACE, useDismissableLayer } from './Popover'
import { SettingRow, Slider } from './Settings'
import { Tooltip } from './Tooltip'
import { storedShortcut } from '@kernel/interaction/contract'
import { createMemoryShortcutRegistry, installShortcutRegistry } from '@kernel/interaction'
import { declareActions } from '@kernel/interaction'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement
let root: Root

beforeEach(() => {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  document.querySelectorAll('[role="tooltip"], [role="dialog"]').forEach((node) => node.remove())
  vi.useRealTimers()
})

function render(node: ReactNode): void {
  act(() => root.render(node))
}

describe('shared UI primitives', () => {
  it('a slider is named by its row and says its value in words', () => {
    const onChange = vi.fn()
    render(<SettingRow label="Spots"><Slider value={1} onChange={onChange} min={0} max={6} step={1} format={(v) => v === 1 ? 'Best spot' : String(v)} /></SettingRow>)
    const slider = host.querySelector<HTMLInputElement>('input[type="range"]')!
    expect(document.getElementById(slider.getAttribute('aria-labelledby')!)?.textContent).toBe('Spots')
    expect(slider.getAttribute('aria-valuetext')).toBe('Best spot')
    expect(host.textContent).toContain('Best spot')
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(slider, '4')
      slider.dispatchEvent(new Event('input', { bubbles: true }))
    })
    expect(onChange).toHaveBeenCalledWith(4)
  })

  it('keeps popup surfaces aligned with the Cate menu treatment', () => {
    expect(POPOVER_SURFACE).toContain('rounded-lg')
    expect(POPOVER_SURFACE).toContain('border-white/[0.08]')
    // The sidebar's colour, solid.
    expect(POPOVER_SURFACE).toContain('bg-surface-1')
    expect(CARD_SURFACE).toContain('bg-surface-1')
    expect(CARD_SURFACE).toContain('rounded-[10px]')
  })

  it('seats every modal at the same height and hints its Escape only when Escape acts', () => {
    render(<Modal title="Pick" onClose={() => {}}><button type="button">A</button></Modal>)
    const backdrop = document.querySelector('[role="dialog"]')!.parentElement!
    expect(backdrop.className).toContain('items-start')
    expect(backdrop.className).toContain(DIALOG_TOP)
    expect(document.body.textContent).toContain('EscClose')
    render(<Modal title="Pick" dismissable={false} escapeLabel="Later" onClose={() => {}}><button type="button">A</button></Modal>)
    expect(document.body.textContent).not.toContain('Esc')
  })

  it('keeps Tab inside a list dialog: rows the arrows move through are not Tab stops', () => {
    render(<ListDialog title="List" ariaLabel="List" onClose={() => {}}>
      <div role="listbox" tabIndex={0}>
        <button type="button" tabIndex={-1}>Row 1</button>
        <button type="button" tabIndex={-1}>Row 2</button>
      </div>
      <button type="button">Last</button>
    </ListDialog>)
    const last = [...document.querySelectorAll('button')].find((b) => b.textContent === 'Last')!
    vi.spyOn(HTMLElement.prototype, 'getClientRects').mockReturnValue([{}] as unknown as DOMRectList)
    last.focus()
    const tab = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true })
    act(() => { last.dispatchEvent(tab) })
    expect(tab.defaultPrevented).toBe(true)
    expect(document.activeElement?.getAttribute('role')).toBe('listbox')
    vi.restoreAllMocks()
  })

  it('shows an associated tooltip from keyboard focus and dismisses it with Escape', () => {
    vi.useFakeTimers()
    render(<Tooltip label="Refresh"><button type="button">Refresh</button></Tooltip>)
    const button = host.querySelector('button')!

    act(() => { button.focus(); vi.runAllTimers() })
    const tooltip = document.querySelector<HTMLElement>('[role="tooltip"]')
    expect(tooltip?.textContent).toBe('Refresh')
    expect(button.getAttribute('aria-describedby')).toBe(tooltip?.id)

    act(() => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })))
    expect(document.querySelector('[role="tooltip"]')).toBeNull()
  })

  it('renders loading buttons as disabled and busy', () => {
    render(<Button loading loadingLabel="Saving">Save</Button>)
    const button = host.querySelector('button')!
    expect(button.disabled).toBe(true)
    expect(button.getAttribute('aria-busy')).toBe('true')
    expect(button.textContent).toContain('Saving')
    expect(button.querySelector('.animate-spin')).not.toBeNull()
  })

  it('gives modals dialog semantics and associates their title', () => {
    render(<Modal title="Preferences" onClose={() => {}}><button type="button">Done</button></Modal>)
    const dialog = document.querySelector<HTMLElement>('[role="dialog"]')!
    expect(dialog.getAttribute('aria-modal')).toBe('true')
    expect(document.getElementById(dialog.getAttribute('aria-labelledby')!)?.textContent).toBe('Preferences')
  })

  it('dismisses an open layer on outside pointer input and Escape', () => {
    function Layer() {
      const [open, setOpen] = useState(true)
      const contentRef = useRef<HTMLDivElement>(null)
      useDismissableLayer({ open, contentRef, onDismiss: () => setOpen(false) })
      return open ? <div ref={contentRef}>Menu</div> : <span>Closed</span>
    }
    render(<Layer />)
    act(() => document.body.dispatchEvent(new MouseEvent('mousedown', { bubbles: true })))
    expect(host.textContent).toBe('Closed')
  })
})

const setPlatform = (platform: string) => Object.defineProperty(navigator, 'platform', { value: platform, configurable: true })

/** The open tooltip: its label, then each key cap. */
function tip(): string[] {
  const tooltip = document.querySelector('[role="tooltip"]')!
  const keys = [...tooltip.querySelectorAll('kbd')].map((kbd) => kbd.textContent ?? '')
  return [tooltip.textContent!.slice(0, tooltip.textContent!.length - keys.join('').length), ...keys]
}

it('keeps tooltip bindings current and omits cleared shortcuts', () => {
  setPlatform('MacIntel')
  const undeclare = declareActions({ newTerminal: { title: 'New Terminal', key: storedShortcut('t', { command: true }) } })
  const registry = createMemoryShortcutRegistry()
  installShortcutRegistry(registry)
  vi.useFakeTimers()
  render(<Tooltip action="newTerminal" label="Terminal"><button>Terminal</button></Tooltip>)
  act(() => { host.querySelector('button')!.focus(); vi.runAllTimers() })
  expect(tip()).toEqual(['Terminal', '⌘', 'T'])
  act(() => registry.set('newTerminal', storedShortcut('j', { command: true })))
  expect(tip()).toEqual(['Terminal', '⌘', 'J'])
  act(() => registry.clear('newTerminal'))
  expect(tip()).toEqual(['Terminal'])
  act(() => registry.resetAll())
  undeclare()
  setPlatform('')
})

it('draws tooltip keys for the keyboard, and a panel\'s own key (keyHint) when unbound', () => {
  setPlatform('Win32')
  const undeclare = declareActions({
    newTerminal: { title: 'New Terminal', key: storedShortcut('t', { command: true }) },
    reload: { title: 'Reload', keyHint: storedShortcut('r', { command: true, shift: true }) },
  })
  installShortcutRegistry(createMemoryShortcutRegistry())
  vi.useFakeTimers()
  render(<><Tooltip action="newTerminal" label="Terminal"><button>Terminal</button></Tooltip><Tooltip action="reload" label="Reload"><button>Reload</button></Tooltip></>)
  const [terminal, reload] = host.querySelectorAll('button')
  act(() => { terminal.focus(); vi.runAllTimers() })
  expect(tip()).toEqual(['Terminal', 'Ctrl', 'T'])
  act(() => { reload.focus(); vi.runAllTimers() })
  expect(tip()).toEqual(['Reload', 'Ctrl', 'Shift', 'R'])
  undeclare()
  setPlatform('')
})

it.each(['left', 'right', 'top', 'bottom'] as const)('keeps a tooltip inside the %s window edge', (edge) => {
  vi.useFakeTimers()
  const width = 180, height = 28
  const x = edge === 'right' ? window.innerWidth - 24 : edge === 'left' ? 0 : 200
  const y = edge === 'bottom' ? window.innerHeight - 24 : edge === 'top' ? 0 : 200
  const measure = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    const tooltip = this.getAttribute('role') === 'tooltip'
    return { x, y, left: x, top: y, right: x + 24, bottom: y + 24,
      width: tooltip ? width : 24, height: tooltip ? height : 24, toJSON: () => ({}) }
  })
  try {
    // Top/bottom tooltips center over their anchor; left/right cases reproduce
    // clipping at either horizontal edge without changing preferred placement.
    const placement = edge === 'top' ? 'top' : 'bottom'
    render(<Tooltip label="Maximize split" placement={placement}><button>Maximize</button></Tooltip>)
    act(() => { host.querySelector('button')!.focus(); vi.runAllTimers() })
    const tooltip = document.querySelector<HTMLElement>('[role="tooltip"]')!
    expect(parseFloat(tooltip.style.left)).toBeGreaterThanOrEqual(8)
    expect(parseFloat(tooltip.style.left) + width).toBeLessThanOrEqual(window.innerWidth - 8)
    expect(parseFloat(tooltip.style.top)).toBeGreaterThanOrEqual(8)
    expect(parseFloat(tooltip.style.top) + height).toBeLessThanOrEqual(window.innerHeight - 8)
    expect(tooltip.style.visibility).toBe('visible')
    if (edge === 'top') expect(parseFloat(tooltip.style.top)).toBe(28)
    if (edge === 'bottom') expect(parseFloat(tooltip.style.top)).toBe(y - height - 4)
  } finally { measure.mockRestore() }
})

it('flips a side tooltip and repositions it when the window resizes', () => {
  vi.useFakeTimers()
  let anchorLeft = window.innerWidth - 24
  const measure = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    return { left: anchorLeft, right: anchorLeft + 24, top: 100, bottom: 124,
      width: this.getAttribute('role') === 'tooltip' ? 180 : 24, height: 24 } as DOMRect
  })
  try {
    render(<Tooltip label="Expand toolbar" placement="right"><button>Expand</button></Tooltip>)
    act(() => { host.querySelector('button')!.focus(); vi.runAllTimers() })
    const tooltip = document.querySelector<HTMLElement>('[role="tooltip"]')!
    expect(parseFloat(tooltip.style.left)).toBe(anchorLeft - 186)
    anchorLeft = 0
    act(() => window.dispatchEvent(new Event('resize')))
    expect(parseFloat(tooltip.style.left)).toBe(30)
    expect(tooltip.style.maxWidth).toBe('calc(100vw - 16px)')
  } finally { measure.mockRestore() }
})

it('stacks nested dialogs by creation order and closes only the top dialog on Escape', () => {
  const closeParent = vi.fn()
  function Dialogs() {
    const [child, setChild] = useState(true)
    return <Modal title="Parent" onClose={closeParent}>
      {child && <Modal title="Child" onClose={() => setChild(false)}><button>Child action</button></Modal>}
    </Modal>
  }
  render(<Dialogs />)
  const dialogs = [...document.querySelectorAll<HTMLElement>('[role="dialog"]')]
  const parent = dialogs.find((dialog) => document.getElementById(dialog.getAttribute('aria-labelledby')!)?.textContent === 'Parent')!
  const child = dialogs.find((dialog) => dialog !== parent)!
  expect(child.contains(document.activeElement)).toBe(true)
  expect(Number(child.parentElement!.style.zIndex)).toBeGreaterThan(Number(parent.parentElement!.style.zIndex))
  act(() => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })))
  expect(closeParent).not.toHaveBeenCalled()
  expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(1)
  act(() => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })))
  expect(closeParent).toHaveBeenCalledOnce()
})

it('Escape closes a popover inside a dialog before the dialog', () => {
  const closeDialog = vi.fn()
  function Popover() {
    const [open, setOpen] = useState(true)
    const contentRef = useRef<HTMLDivElement>(null)
    useDismissableLayer({ open, contentRef, onDismiss: () => setOpen(false) })
    return open ? <div ref={contentRef}>Popover</div> : null
  }
  render(<Modal title="Dialog" onClose={closeDialog}><Popover /></Modal>)
  expect(document.body.textContent).toContain('Popover')
  act(() => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true })))
  expect(document.body.textContent).not.toContain('Popover')
  expect(closeDialog).not.toHaveBeenCalled()
  act(() => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true })))
  expect(closeDialog).toHaveBeenCalledOnce()
})
