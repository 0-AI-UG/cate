import { beforeEach, describe, expect, it, vi } from 'vitest'
import { applyOp, createDocument, MAIN_WINDOW, opChanges, placementOf, type DocBatch, type DocChange, type WorkspaceDocument } from '@workspace/document/contract'

const h = vi.hoisted(() => ({ doc: null as unknown as WorkspaceDocument }))
vi.mock('@client/document', async (original) => ({
  ...await original<object>(),
  documentStoreFor: () => ({
    getSnapshot: () => h.doc,
    propose: (op: DocChange | DocBatch) => {
      for (const change of opChanges(op)) h.doc = applyOp(h.doc, change).doc
      return { ok: true }
    },
  }),
  clientStateFor: () => ({ getSnapshot: () => ({ activeTabs: {} }), setActiveTab: vi.fn(), setSelection: vi.fn(), pushIntent: vi.fn(), peek: vi.fn(), focus: vi.fn() }),
  windowLayoutsFor: () => null,
}))

import { installCanvasTargetPicker, openLink, registerPanelDefinitions } from '@client/host'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { planPlacementOn } from './placement'
import { createMobileSpots } from './spotRequest'

registerPanelDefinitions([...PANEL_DEFINITIONS])

beforeEach(() => {
  h.doc = createDocument()
  const add = (change: DocChange) => { h.doc = applyOp(h.doc, change).doc }
  add({ kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'cv', canvasId: 'c', fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } })
  add({ kind: 'addPanel', record: { id: 'term', type: 'terminal', title: 'term', fields: {} }, at: { to: 'canvas', canvasId: 'c', nodeId: 'n1', stackId: 'k1', rect: { origin: { x: 0, y: 0 }, size: { width: 600, height: 400 } } } })
})

describe('a link tapped on a canvas', () => {
  const tap = () => openLink('ws', { kind: 'url', url: 'http://localhost:3000' }, { from: 'term' })
  const setUp = () => {
    const spots = createMobileSpots()
    installCanvasTargetPicker(spots)
    return spots
  }

  it('asks for a spot beside the panel it was tapped in, and opens there', async () => {
    const spots = setUp()
    const opened = tap()
    await vi.waitFor(() => expect(spots.request()).toMatchObject({ canvasPanelId: 'cv', panelType: 'browser', sourcePanelId: 'term' }))
    const plan = planPlacementOn(h.doc, 'cv', { kind: 'panel', type: 'browser' }, { x: 0, y: 0, width: 1200, height: 800 }, 'term')
    const spot = plan && 'pick' in plan ? plan.pick[0] : undefined
    // What a panel opens gets no area suggested.
    expect(spot?.area).toBeUndefined()
    spots.answer(spots.request()!.id, spot!)
    const id = await opened
    const at = placementOf(h.doc, id as string)
    expect(at?.kind).toBe('node')
    expect(h.doc.canvases.c.nodes[at?.kind === 'node' ? at.dock.nodeId : ''].rect.origin).toEqual({ x: spot!.rect.x, y: spot!.rect.y })
    expect(spots.request()).toBeNull()
  })

  it('opens nothing when the person gives up, or a newer link asks', async () => {
    const spots = setUp()
    const first = tap()
    await vi.waitFor(() => expect(spots.request()).not.toBeNull())
    const stale = spots.request()!.id
    const second = tap()
    expect(await first).toBeNull()
    spots.answer(stale, null)
    expect(spots.request()).not.toBeNull()
    spots.answer(spots.request()!.id, null)
    expect(await second).toBeNull()
    expect(Object.keys(h.doc.panels)).toEqual(['cv', 'term'])
  })
})
