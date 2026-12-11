import { act, type ComponentProps } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installMockClientUi } from '../../../../../../test/clientUi'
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
    className: '',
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
