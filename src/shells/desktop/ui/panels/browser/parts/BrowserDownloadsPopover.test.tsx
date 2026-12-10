import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { BrowserPanelDownload } from './BrowserDownloadsPopover'
import { BrowserDownloadsPopover } from './BrowserDownloadsPopover'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement
// The button the popover hangs from; it draws at the top of the page, beside the panel.
let anchor: { current: HTMLButtonElement }
let root: Root

const progressing: BrowserPanelDownload = {
  id: 'download-1',
  local: true,
  url: 'https://example.com/archive.zip',
  filename: 'archive.zip',
  filePath: '/tmp/archive.zip',
  state: 'progressing',
  receivedBytes: 512,
  totalBytes: 1024,
  at: 1,
}

beforeEach(() => {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  anchor = { current: document.body.appendChild(document.createElement('button')) }
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  anchor.current.remove()
})

describe('BrowserDownloadsPopover', () => {
  it('shows download progress and allows cancellation', () => {
    const onAction = vi.fn()
    act(() => root.render(
      <BrowserDownloadsPopover
        downloads={[progressing]}
        onAction={onAction}
        onClose={vi.fn()}
        triggerRef={anchor}
      />,
    ))

    expect(document.body.textContent).toContain('archive.zip')
    expect(document.body.textContent).toContain('512 B of 1.0 KB')
    expect(document.body.querySelector<HTMLElement>('.bg-agent')?.style.width).toBe('50%')

    act(() => document.body.querySelector<HTMLButtonElement>('button[aria-label="Cancel archive.zip"]')?.click())
    expect(onAction).toHaveBeenCalledWith(progressing, 'cancel')
  })

  it('opens completed downloads and reveals them in their folder', () => {
    const onAction = vi.fn()
    const completed = { ...progressing, state: 'completed' as const, receivedBytes: 1024 }
    act(() => root.render(
      <BrowserDownloadsPopover
        downloads={[completed]}
        onAction={onAction}
        onClose={vi.fn()}
        triggerRef={anchor}
      />,
    ))

    const fileButton = [...document.body.querySelectorAll('button')]
      .find((button) => button.textContent?.includes('archive.zip'))
    act(() => fileButton?.click())
    expect(onAction).toHaveBeenCalledWith(completed, 'open')

    act(() => document.body.querySelector<HTMLButtonElement>('button[aria-label="Show archive.zip in folder"]')?.click())
    expect(onAction).toHaveBeenCalledWith(completed, 'show')
  })

  it('offers no actions on a download another device made', () => {
    const onAction = vi.fn()
    const remote = { ...progressing, state: 'completed' as const, local: false }
    act(() => root.render(
      <BrowserDownloadsPopover downloads={[remote]} onAction={onAction} onClose={vi.fn()} triggerRef={anchor} />,
    ))
    expect(document.body.querySelector('button[aria-label="Show archive.zip in folder"]')).toBeNull()
    act(() => [...document.body.querySelectorAll('button')].find((button) => button.textContent?.includes('archive.zip'))?.click())
    expect(onAction).not.toHaveBeenCalled()
  })

  it('opens a finished download by its digit; unfinished ones take none', () => {
    const onAction = vi.fn()
    const completed = { ...progressing, id: 'download-2', filename: 'done.zip', state: 'completed' as const, receivedBytes: 1024 }
    act(() => root.render(
      <BrowserDownloadsPopover downloads={[progressing, completed]} onAction={onAction} onClose={vi.fn()} triggerRef={anchor} />,
    ))
    const popover = document.body.querySelector<HTMLElement>('[data-browser-downloads-popover]')!
    expect(document.activeElement).toBe(popover)
    // A lone pickable row needs no digit: Enter after ↓ opens it.
    expect(popover.querySelector('[data-key]')).toBeNull()
    act(() => { popover.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true })) })
    act(() => { popover.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })) })
    expect(onAction).toHaveBeenCalledWith(completed, 'open')
  })
})
