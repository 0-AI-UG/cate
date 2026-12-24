import { act, useState, type ComponentProps } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installMockClientUi } from '../../../../../../test/clientUi'
import { stepBrowserZoom } from '@panels/browser/contract'
import { BrowserMenu } from './BrowserMenu'
import { ContextMenuHost } from '../../../kernel/interaction'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement
let root: Root
let ui: ReturnType<typeof installMockClientUi>

beforeEach(() => {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  ui = installMockClientUi()
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
})

type Props = ComponentProps<typeof BrowserMenu>

function render(overrides: Partial<Props> = {}): Props {
  const props: Props = {
    bookmarks: [],
    onNewTab: vi.fn(),
    onNavigate: vi.fn(),
    onOpenHistory: vi.fn(),
    onOpenPasswordManager: vi.fn(),
    viewport: { preset: 'compact' },
    onViewportChange: vi.fn(),
    zoomPercent: 100,
    onZoomOut: vi.fn(),
    onZoomIn: vi.fn(),
    onZoomReset: vi.fn(),
    ...overrides,
  }
  act(() => root.render(<><BrowserMenu {...props} /><ContextMenuHost /></>))
  return props
}

/** The menu over a zoom and a viewport that change, as the panel holds them. */
function renderLive(): Props {
  const props = render()
  function Live(): JSX.Element {
    const [zoom, setZoom] = useState(1)
    const [viewport, setViewport] = useState<Props['viewport']>({ preset: 'compact' })
    return <BrowserMenu {...props} zoomPercent={Math.round(zoom * 100)} onZoomIn={() => setZoom(stepBrowserZoom(zoom, 1))}
      viewport={viewport} onViewportChange={(next) => { props.onViewportChange(next); setViewport(next) }} />
  }
  act(() => root.render(<><Live /><ContextMenuHost /></>))
  return props
}

const typeInto = (field: HTMLInputElement, value: string) => act(async () => {
  field.focus()
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, value)
  field.dispatchEvent(new Event('input', { bubbles: true }))
})

const trigger = () => host.querySelector<HTMLButtonElement>('button[aria-label="Browser menu"]')!
const open = () => act(async () => { trigger().click() })
const menu = () => document.body.querySelector<HTMLElement>('[role="menu"][aria-label="Browser menu"]')
const row = (text: string) => [...document.body.querySelectorAll<HTMLButtonElement>('[role^="menuitem"]')].find((button) => button.textContent?.includes(text))!

describe('BrowserMenu', () => {
  it('opens from its "⋯" and toggles closed from it', async () => {
    render()
    expect(menu()).toBeNull()
    await open()
    expect(menu()).not.toBeNull()
    act(() => {
      trigger().dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))
      trigger().click()
    })
    expect(menu()).toBeNull()
  })

  it('shows the current page zoom and invokes all zoom controls', async () => {
    const props = render({ zoomPercent: 67 })
    await open()
    expect(document.body.textContent).toContain('67%')
    act(() => {
      ;(document.body.querySelector('button[aria-label="Zoom out"]') as HTMLButtonElement).click()
      ;(document.body.querySelector('button[aria-label="Reset zoom"]') as HTMLButtonElement).click()
      ;(document.body.querySelector('button[aria-label="Zoom in"]') as HTMLButtonElement).click()
    })
    expect(props.onZoomOut).toHaveBeenCalledOnce()
    expect(props.onZoomReset).toHaveBeenCalledOnce()
    expect(props.onZoomIn).toHaveBeenCalledOnce()
  })

  it('opens Cate settings at the Browser section and closes', async () => {
    render()
    await open()
    await act(async () => { row('Browser settings').click() })
    expect(ui.openSettings).toHaveBeenCalledWith('workspace-browser')
    expect(menu()).toBeNull()
  })

  it('opens history and password management inside the browser', async () => {
    const props = render()
    await open()
    await act(async () => { row('History').click() })
    await open()
    await act(async () => { row('Passwords and autofill').click() })
    expect(props.onOpenHistory).toHaveBeenCalledOnce()
    expect(props.onOpenPasswordManager).toHaveBeenCalledOnce()
  })

  it('offers bookmarks only when there are some, and navigates from the submenu', async () => {
    render()
    await open()
    expect(row('Bookmarks').disabled).toBe(true)
    act(() => trigger().click())

    const props = render({ bookmarks: [{ url: 'https://example.com/docs', title: 'Example docs', addedAt: 1 }] })
    await open()
    act(() => { row('Bookmarks').dispatchEvent(new MouseEvent('mouseover', { bubbles: true })) })
    // The submenu is drawn beside its row, outside the menu.
    const bookmark = document.querySelector<HTMLButtonElement>('[data-menu-submenu] [role="menuitem"]')!
    expect(bookmark.textContent).toContain('Example docs')
    await act(async () => { bookmark.click() })
    expect(props.onNavigate).toHaveBeenCalledWith('https://example.com/docs')
    expect(menu()).toBeNull()
  })

  it('picks the viewport from a submenu with the current one checked', async () => {
    const props = render()
    await open()
    act(() => { row('Viewport').dispatchEvent(new MouseEvent('mouseover', { bubbles: true })) })
    const options = [...document.querySelectorAll<HTMLButtonElement>('[data-menu-submenu] [role="menuitemcheckbox"]')]
    expect(options.map((option) => [option.textContent, option.getAttribute('aria-checked')])).toEqual([
      ['Fit panel', 'true'], ['Desktop', 'false'], ['Mobile', 'false'], ['Custom', 'false'],
    ])
    await act(async () => { options[2].click() })
    expect(props.onViewportChange).toHaveBeenCalledWith(expect.objectContaining({ preset: 'mobile' }))
  })

  it('takes an exact viewport size in the submenu, from any preset', async () => {
    const props = renderLive()
    await open()
    await act(async () => { row('Viewport').dispatchEvent(new MouseEvent('mouseover', { bubbles: true })) })
    const field = (label: string) => document.querySelector<HTMLInputElement>(`[data-menu-submenu] input[aria-label="${label}"]`)!
    expect([field('Viewport width').value, field('Viewport height').value]).toEqual(['1280', '800'])

    await typeInto(field('Viewport width'), '999')
    expect(field('Viewport width').value).toBe('999')
    // Crossing the menu on the way to the next field keeps the submenu.
    act(() => { row('History').dispatchEvent(new MouseEvent('mouseover', { bubbles: true })) })
    await act(async () => { field('Viewport height').focus() })
    expect(props.onViewportChange).toHaveBeenLastCalledWith({ preset: 'custom', width: 999, height: 800 })

    // Pressing outside keeps what was typed.
    await typeInto(field('Viewport height'), '700')
    await act(async () => { document.body.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, clientX: 900, clientY: 600 })) })
    expect(props.onViewportChange).toHaveBeenLastCalledWith({ preset: 'custom', width: 999, height: 700 })
    expect(menu()).toBeNull()
  })

  it('follows the zoom while it is open, so each press goes one step further', async () => {
    renderLive()
    await open()
    const press = () => act(async () => { document.body.querySelector<HTMLButtonElement>('button[aria-label="Zoom in"]')!.click() })
    await press()
    await press()
    await press()
    expect(document.body.querySelector('button[aria-label="Reset zoom"]')!.textContent).toBe('150%')
  })

  it('opens right under its button, right edges aligned', async () => {
    render()
    trigger().getBoundingClientRect = () => ({ left: 470, right: 500, top: 70, bottom: 100, width: 30, height: 30, x: 470, y: 70, toJSON: () => ({}) })
    await open()
    const surface = menu()!.closest<HTMLElement>('.fixed')!
    expect(surface.style.top).toBe('104px')
    expect(surface.style.left).toBe(`${500 - 224}px`)
  })

  it('takes focus when shown so the digits it draws pick rows', async () => {
    const props = render()
    await open()
    expect(document.activeElement).toBe(menu())
    const chips = [...menu()!.querySelectorAll<HTMLElement>('[data-key]')].map((chip) => `${chip.dataset.key} ${chip.textContent}`)
    expect(chips).toEqual(['1 New tab', '2 History', '3 Passwords and autofill', '4 Viewport', '5 Browser settings…'])
    const press = (key: string) => act(async () => { document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })) })
    await press('2')
    expect(props.onOpenHistory).toHaveBeenCalledOnce()
    expect(menu()).toBeNull()
  })
})
