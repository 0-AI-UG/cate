import { readFileSync } from 'node:fs'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act, type ReactNode } from 'react'
import { ShimmerText, SWEEP_PERIOD_MS } from './ShimmerText'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

describe('ShimmerText', () => {
  let host: HTMLDivElement | null = null
  let root: Root | null = null

  afterEach(() => {
    if (root) act(() => root?.unmount())
    host?.remove()
    host = null
    root = null
  })

  function root_unmount() {
    root?.unmount()
    root = null
  }

  function render(node: ReactNode) {
    host = document.createElement('div')
    document.body.appendChild(host)
    const renderRoot = createRoot(host)
    root = renderRoot
    act(() => renderRoot.render(node))
    return host.firstElementChild as HTMLElement
  }

  it('is plain tinted text while inactive', () => {
    const text = render(<ShimmerText active={false} color="#f00">claude</ShimmerText>)
    expect(text.className).not.toContain('cate-shimmer')
    expect(text.style.color).toBe('rgb(255, 0, 0)')
    expect(text.children).toHaveLength(0)
    expect(text.textContent).toBe('claude')
  })

  it('sweeps a hidden copy over the text while active', () => {
    const text = render(<ShimmerText active color="#f00">claude</ShimmerText>)
    expect(text.className).toContain('cate-shimmer')
    expect(text.style.color).toBe('rgb(255, 0, 0)')
    const band = text.querySelector('.cate-shimmer-band')!
    expect(band.getAttribute('aria-hidden')).toBe('true')
    expect(band.querySelector('.cate-shimmer-copy')?.textContent).toBe('claude')
  })

  it('sweeps once per period on a shared root class, skips sweeps while unfocused, and stops when idle', () => {
    vi.useFakeTimers()
    const focused = vi.spyOn(document, 'hasFocus').mockReturnValue(true)
    const root = document.documentElement
    const phase = () => ['cate-sweep-a', 'cate-sweep-b'].filter((c) => root.classList.contains(c))
    try {
      render(<div><ShimmerText active>one</ShimmerText><ShimmerText active>two</ShimmerText></div>)
      const first = phase()
      expect(first).toHaveLength(1)
      act(() => { vi.advanceTimersByTime(SWEEP_PERIOD_MS) })
      const second = phase()
      expect(second).toHaveLength(1)
      expect(second).not.toEqual(first)
      focused.mockReturnValue(false)
      act(() => { vi.advanceTimersByTime(SWEEP_PERIOD_MS) })
      expect(phase()).toEqual(second)
      act(() => root_unmount())
      expect(phase()).toEqual([])
    } finally {
      focused.mockRestore()
      vi.useRealTimers()
    }
  })

  it('keeps the selected tab’s text color when the title starts shimmering', () => {
    const styles = document.createElement('style')
    styles.textContent = readFileSync('src/shells/desktop/renderer/styles/globals.css', 'utf8')
    document.head.append(styles)
    try {
      const tab = render(
        <div style={{ color: '#abb2bf' }}>
          <ShimmerText active={false}>Codex</ShimmerText>
          <ShimmerText active>Create release</ShimmerText>
        </div>,
      )
      const [idle, running] = Array.from(tab.children)
      expect(getComputedStyle(idle).color).toBe('rgb(171, 178, 191)')
      expect(getComputedStyle(running).color).toBe(getComputedStyle(idle).color)
    } finally {
      styles.remove()
    }
  })
})
