import { afterEach, describe, expect, it, vi } from 'vitest'
import { MAIN_WINDOW } from '@workspace/document/contract'
import type { Rect } from '@workspace/canvas/contract'
import { installMockClientUi } from '../../../../../../test/clientUi'
import { add, attachTestWorkspace, buildDocument, fakeWork, type TestWorkspace } from '../../../../../../test/clientWorkspace'
import { clampToScreens } from './bounds'
import { closeDetachedWindow } from './closeWindow'
import { detachedWindows, panelWindowIndex, panelsByWindow, windowTitle } from './panelIndex'
import type { WindowRef, WindowsPort } from './ports'
import { openWindowAt, syncDetachedWindows } from './windowSync'

const main = { windowId: MAIN_WINDOW }
const bounds = (x: number): Rect => ({ origin: { x, y: 100 }, size: { width: 800, height: 600 } })

function fixture() {
  return buildDocument([
    add('cv', { to: 'window', ...main }, 'canvas', { canvasId: 'C' }),
    add('onCanvas', { to: 'canvas', canvasId: 'C', nodeId: 'N', stackId: 'ns', rect: bounds(0) }),
    add('d1', { to: 'window', windowId: 'W1'}),
    add('d2', { to: 'window', windowId: 'W1' }),
  ])
}

let ws: TestWorkspace | null = null
afterEach(() => {
  ws?.detach()
  ws = null
})

describe('the cross-window panel index', () => {
  it('is derived from the document, canvas children with their canvas', () => {
    const doc = fixture()
    expect(Object.fromEntries(panelWindowIndex(doc))).toEqual({ cv: MAIN_WINDOW, onCanvas: MAIN_WINDOW, d1: 'W1', d2: 'W1' })
    expect(panelsByWindow(doc)).toEqual({ [MAIN_WINDOW]: ['cv', 'onCanvas'], W1: ['d1', 'd2'] })
    expect(detachedWindows(doc).map((w) => w.id)).toEqual(['W1'])
    expect(windowTitle(doc, 'W1')).toBe('d1')
  })
})

describe('clampToScreens', () => {
  const screens = [{ x: 0, y: 0, width: 1440, height: 900 }, { x: 1440, y: 0, width: 1920, height: 1080 }]
  it('keeps a window on the screen that holds most of it', () => {
    expect(clampToScreens({ origin: { x: 1300, y: 50 }, size: { width: 800, height: 600 } }, screens)).toEqual({ origin: { x: 1440, y: 50 }, size: { width: 800, height: 600 } })
  })
  it('pulls an off-screen window back and shrinks an oversized one', () => {
    expect(clampToScreens({ origin: { x: -5000, y: -40 }, size: { width: 3000, height: 600 } }, screens)).toEqual({ origin: { x: 0, y: 0 }, size: { width: 1440, height: 600 } })
  })
})

function fakePort() {
  const opened: (WindowRef & { bounds?: Rect })[] = []
  const closed: WindowRef[] = []
  const port: WindowsPort = {
    open: (w) => { opened.push(w) },
    close: (w) => { closed.push(w) },
  }
  return { port, opened, closed }
}

describe('syncDetachedWindows', () => {
  it('opens and closes native windows with the document', () => {
    ws = attachTestWorkspace('w', fixture())
    const fake = fakePort()
    const stop = syncDetachedWindows('w', fake.port)
    expect(fake.opened).toEqual([{ workspaceId: 'w', windowId: 'W1' }])

    ws.remote(add('d3', { to: 'window', windowId: 'W2'}))
    expect(fake.opened.map((w) => w.windowId)).toEqual(['W1', 'W2'])

    ws.remote({ kind: 'closeWindow', windowId: 'W2' })
    expect(fake.closed).toEqual([{ workspaceId: 'w', windowId: 'W2' }])
    stop()
    expect(fake.closed.map((w) => w.windowId)).toEqual(['W2', 'W1'])
  })

  it('closes a window once its last panel closed or left it', () => {
    ws = attachTestWorkspace('w', fixture())
    const fake = fakePort()
    const stop = syncDetachedWindows('w', fake.port)
    ws.remote({ kind: 'removePanels', ids: ['d1'] })
    expect(fake.closed).toEqual([])
    ws.remote({ kind: 'placePanel', id: 'd2', at: { to: 'window', ...main } })
    expect(fake.closed).toEqual([{ workspaceId: 'w', windowId: 'W1' }])
    stop()
  })

  it('opens a window this client detached where it asked; the position is never in the document', () => {
    ws = attachTestWorkspace('w', fixture())
    const fake = fakePort()
    const stop = syncDetachedWindows('w', fake.port)
    openWindowAt('w', 'W3', bounds(640))
    ws.document.propose(add('d4', { to: 'window', windowId: 'W3'}))
    expect(fake.opened.at(-1)).toEqual({ workspaceId: 'w', windowId: 'W3', bounds: bounds(640) })
    expect(ws.confirmed().windows.W3).not.toHaveProperty('bounds')
    stop()
  })
})

describe('closeDetachedWindow', () => {
  it('asks once, with the work in it, then sends closeWindow with the work it drops', async () => {
    ws = attachTestWorkspace('w', fixture())
    const work = fakeWork(['d2'])
    const ui = installMockClientUi({ confirmCloseWork: vi.fn(async () => 'discard' as const) })
    const propose = vi.spyOn(ws.document, 'propose')
    expect(await closeDetachedWindow('w', 'W1')).toBe(true)
    expect(ui.confirmCloseWork.mock.calls).toEqual([[{ message: 'Close this window and its 2 panels?', detail: 'Open work: 1 busy terminal.', canSave: false }]])
    expect(ui.confirm).not.toHaveBeenCalled()
    expect(propose).toHaveBeenCalledWith({ kind: 'closeWindow', windowId: 'W1', discard: ['d2'] })
    expect(ws.confirmed().windows.W1).toBeUndefined()
    expect(ws.confirmed().panels.d1).toBeUndefined()
    work.stop()
  })

  it('keeps the window when the user declines', async () => {
    ws = attachTestWorkspace('w', fixture())
    installMockClientUi({ confirm: vi.fn().mockResolvedValue(false) })
    expect(await closeDetachedWindow('w', 'W1')).toBe(false)
    expect(ws.confirmed().windows.W1).toBeDefined()
  })

  it('never closes the main window', async () => {
    ws = attachTestWorkspace('w', fixture())
    expect(await closeDetachedWindow('w', MAIN_WINDOW)).toBe(false)
  })
})
