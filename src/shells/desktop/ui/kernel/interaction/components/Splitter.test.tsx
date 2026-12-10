import { afterEach, describe, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act, type ReactNode } from 'react'
import { Splitter } from './Splitter'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

describe('Splitter', () => {
  let host: HTMLDivElement | null = null
  let root: Root | null = null

  afterEach(() => {
    if (root) act(() => root?.unmount())
    host?.remove()
    host = null
    root = null
  })

  function render(node: ReactNode): HTMLElement {
    host = document.createElement('div')
    document.body.appendChild(host)
    const renderRoot = createRoot(host)
    root = renderRoot
    act(() => renderRoot.render(node))
    return host.querySelector<HTMLElement>('[role="separator"]')!
  }

  it('reports the offset since the press until the pointer is released', () => {
    const calls: string[] = []
    const handle = render(<Splitter orientation="vertical" label="Resize" onResizeStart={() => calls.push('start')} onResize={(offset) => calls.push(`move ${offset}`)} onResizeEnd={() => calls.push('end')} className="relative" />)
    act(() => { handle.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, clientX: 100 })) })
    expect(handle.hasAttribute('data-active')).toBe(true)
    act(() => { document.dispatchEvent(new PointerEvent('pointermove', { clientX: 90 })) })
    act(() => { document.dispatchEvent(new PointerEvent('pointermove', { clientX: 130 })) })
    act(() => { document.dispatchEvent(new PointerEvent('pointerup')) })
    act(() => { document.dispatchEvent(new PointerEvent('pointermove', { clientX: 200 })) })
    expect(calls).toEqual(['start', 'move -10', 'move 30', 'end'])
    expect(handle.hasAttribute('data-active')).toBe(false)
  })

  it('moves by a step per arrow key along its axis only', () => {
    const onResize = vi.fn()
    const handle = render(<Splitter orientation="horizontal" label="Resize" keyStep={10} onResize={onResize} value={{ now: 50.4, min: 0, max: 100 }} className="relative" />)
    expect(handle.tabIndex).toBe(0)
    expect(handle.getAttribute('aria-orientation')).toBe('horizontal')
    expect(handle.getAttribute('aria-valuenow')).toBe('50')
    act(() => { handle.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true })) })
    act(() => { handle.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true })) })
    act(() => { handle.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true })) })
    expect(onResize.mock.calls).toEqual([[10], [-10]])
  })

  it('ends a gesture still in progress when it unmounts', () => {
    const onResizeEnd = vi.fn()
    const handle = render(<Splitter orientation="vertical" label="Resize" onResize={() => {}} onResizeEnd={onResizeEnd} className="relative" />)
    act(() => { handle.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, clientX: 0 })) })
    act(() => root?.unmount())
    root = null
    expect(onResizeEnd).toHaveBeenCalledTimes(1)
    expect(document.body.style.cursor).toBe('')
  })
})
