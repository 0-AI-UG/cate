import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { afterEach, expect, it, vi } from 'vitest'

const h = vi.hoisted(() => ({ drawAgain: vi.fn() }))
vi.mock('@xterm/xterm', () => ({
  Terminal: class {
    element?: HTMLElement
    cols = 80
    rows = 24
    parser = { registerOscHandler: () => ({ dispose() {} }) }
    _core = { _renderService: { _handleIntersectionChange: h.drawAgain } }
    open(parent: HTMLElement) { this.element = parent.appendChild(document.createElement('div')) }
    loadAddon() {}
    registerLinkProvider() { return { dispose() {} } }
    attachCustomKeyEventHandler() {}
    dispose() {}
  },
}))

import { createTerminalXterm } from './xterm'

afterEach(() => { vi.restoreAllMocks(); h.drawAgain.mockClear() })

const box = (left: number) => vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue(new DOMRect(left, 0, 400, 300))

it('draws a terminal that comes back on screen for its first frame, and not one that is still out of view', () => {
  const xterm = createTerminalXterm({ options: {} as never, theme: {}, isMac: true, links: {} as never })
  const parent = document.createElement('div')
  xterm.open(parent)
  xterm.detach()
  const place = box(window.innerWidth + 10)
  xterm.open(parent)
  expect(h.drawAgain).not.toHaveBeenCalled()
  xterm.detach()
  place.mockRestore()
  box(0)
  xterm.open(parent)
  expect(h.drawAgain).toHaveBeenCalledWith({ isIntersecting: true })
})

it('finds the part of xterm that draws again still under its name', () => {
  const source = readFileSync(createRequire(import.meta.url).resolve('@xterm/xterm'), 'utf8')
  expect(source).toContain('_handleIntersectionChange')
  expect(source).toContain('_renderService')
})
