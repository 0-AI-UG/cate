import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest'
import { rectsOverlap } from '@workspace/canvas/contract'
import { MAIN_WINDOW, canvasOf } from '@workspace/document/contract'
import { closePanel, closePanels, registerPanelDefinitions } from '@client/host'
import { add, attachTestWorkspace, buildDocument, fakeWork, testPanelDefinitions, type TestWorkspace } from '../../../../../test/clientWorkspace'
import { installMockClientUi } from '../../../../../test/clientUi'
import './index'

beforeAll(() => registerPanelDefinitions(testPanelDefinitions()))

const main = { windowId: MAIN_WINDOW }
const rect = { origin: { x: 40, y: 40 }, size: { width: 400, height: 300 } }

function twoCanvases() {
  return buildDocument([
    add('cv1', { to: 'window', ...main }, 'canvas', { canvasId: 'C1' }),
    add('cv2', { to: 'window', ...main }, 'canvas', { canvasId: 'C2' }),
    add('a', { to: 'canvas', canvasId: 'C1', nodeId: 'N1', stackId: 'ns1', rect }),
    add('b', { to: 'canvas', canvasId: 'C1', nodeId: 'N2', stackId: 'ns2', rect }),
  ])
}

let ws: TestWorkspace | null = null
afterEach(() => {
  ws?.detach()
  ws = null
})

describe('closing a canvas', () => {
  it('cancel keeps the canvas and its panels', async () => {
    ws = attachTestWorkspace('w', twoCanvases())
    const confirmCloseCanvas = vi.fn(async () => 'cancel' as const)
    installMockClientUi({ confirmCloseCanvas })
    expect(await closePanel('w', 'cv1')).toBe(false)
    expect(confirmCloseCanvas).toHaveBeenCalledWith({ panelCount: 2 })
    expect(Object.keys(ws.confirmed().panels).sort()).toEqual(['a', 'b', 'cv1', 'cv2'])
  })

  it('move puts the panels on the other canvas and removes only the canvas, each on a free spot, as one undo step', async () => {
    ws = attachTestWorkspace('w', twoCanvases())
    installMockClientUi({ confirmCloseCanvas: async () => 'move' as const })
    expect(await closePanel('w', 'cv1')).toBe(true)
    const doc = ws.confirmed()
    expect(doc.panels.cv1).toBeUndefined()
    expect(canvasOf(doc, 'a')).toBe('C2')
    expect(canvasOf(doc, 'b')).toBe('C2')
    const [a, b] = Object.values(doc.canvases.C2.nodes).map((node) => node.rect)
    expect(rectsOverlap(a, b)).toBe(false)
    ws.document.undo()
    expect(ws.confirmed()).toMatchObject({ panels: { cv1: { canvasId: 'C1' } }, canvases: { C1: { nodes: { N1: { rect }, N2: { rect } } }, C2: { nodes: {} } } })
  })

  it('close removes the panels with it, asking nothing more', async () => {
    ws = attachTestWorkspace('w', twoCanvases())
    installMockClientUi({ confirmCloseCanvas: async () => 'close' as const })
    expect(await closePanel('w', 'cv1')).toBe(true)
    expect(Object.keys(ws.confirmed().panels)).toEqual(['cv2'])
  })

  it('moves nothing when a panel closing with it stays', async () => {
    ws = attachTestWorkspace('w', buildDocument([add('t', { to: 'window', ...main })], twoCanvases()))
    const work = fakeWork(['t'])
    const ui = installMockClientUi({ confirmCloseCanvas: async () => 'move' as const, confirmCloseWork: vi.fn(async () => 'cancel' as const) })
    const before = ws.confirmed()
    expect(await closePanels('w', ['cv1', 't'])).toBe(false)
    expect(ui.confirmCloseWork).toHaveBeenCalledWith(expect.objectContaining({ message: 'Close 2 panels?' }))
    expect(ws.confirmed()).toBe(before)
    work.stop()
  })

  it('with no other canvas left, the usual question is the only one', async () => {
    ws = attachTestWorkspace('w', twoCanvases())
    const confirmCloseCanvas = vi.fn(async () => 'cancel' as const)
    const ui = installMockClientUi({ confirm: vi.fn(async () => true), confirmCloseCanvas })
    expect(await closePanels('w', ['cv1', 'cv2'])).toBe(true)
    expect(confirmCloseCanvas).not.toHaveBeenCalled()
    expect(ui.confirm.mock.calls).toEqual([['Close 4 panels?']])
    expect(ws.confirmed().panels).toEqual({})
  })
})
