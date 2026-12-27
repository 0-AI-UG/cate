import { beforeEach, describe, expect, it, vi } from 'vitest'
import { planSpots, registerPanelDefinitions } from '@client/host'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { applyOp, createDocument, opChanges, placementContext, type DocBatch, type DocChange, type WorkspaceDocument } from '@workspace/document/contract'
import { atSpot, freeSpotOn, placementOptions, planPlacementOn } from './placement'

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
}))

registerPanelDefinitions(PANEL_DEFINITIONS)

describe('placementOptions', () => {
  it('leaves a panel without a placement to the dock', () => {
    expect(placementOptions('terminal', undefined)).toEqual({})
    expect(placementOptions('terminal', null)).toEqual({})
  })

  it('places near the canvas panel, where there is room without a point', () => {
    expect(placementOptions('terminal', { canvasPanelId: 'c1' })).toEqual({ near: 'c1' })
  })

  it('centres the panel on the picked point', () => {
    const { width, height } = PANEL_DEFINITIONS.find((definition) => definition.type === 'terminal')!.defaultSize
    expect(placementOptions('terminal', { canvasPanelId: 'c1', point: { x: 1000, y: 500 } })).toEqual({
      near: 'c1',
      position: { x: 1000 - width / 2, y: 500 - height / 2 },
    })
  })
})

describe('planPlacementOn', () => {
  const terminal = { kind: 'panel', type: 'terminal' } as const
  const visible = { x: 0, y: 0, width: 1200, height: 800 }
  const docWith = (nodes: WorkspaceDocument['canvases'][string]['nodes']): WorkspaceDocument => ({
    ...createDocument(),
    panels: { cp: { id: 'cp', type: 'canvas', title: 'Canvas', fields: {}, canvasId: 'c' }, a: { id: 'a', type: 'terminal', title: 'a', fields: {} } },
    canvases: { c: { id: 'c', nodes, areas: {}, notes: {}, skills: {} } },
  })
  const { width, height } = PANEL_DEFINITIONS.find((definition) => definition.type === 'terminal')!.defaultSize

  it('places straight at the centre of an empty canvas', () => {
    expect(planPlacementOn(docWith({}), 'cp', terminal, visible)).toMatchObject({ place: { rect: { x: 600 - width / 2, y: 400 - height / 2, width, height } } })
  })

  it('offers spots beside the nodes there are', () => {
    const node = { id: 'n1', rect: { origin: { x: 0, y: 0 }, size: { width: 400, height: 300 } }, dock: { kind: 'stack' as const, id: 's1', panels: ['a'] } }
    const plan = planPlacementOn(docWith({ n1: node }), 'cp', terminal, visible)
    expect(plan && 'pick' in plan && plan.pick.length).toBeGreaterThan(0)
  })

  it('has no plan without the canvas', () => {
    expect(planPlacementOn(docWith({}), 'missing', terminal, visible)).toBeNull()
  })
})

describe('a picked spot', () => {
  const terminal = { kind: 'panel', type: 'terminal' } as const
  const area = { origin: { x: 0, y: 0 }, size: { width: 500, height: 400 } }
  const grows = { region: area, to: { origin: area.origin, size: { width: 1200, height: 400 } } }
  const placement = { canvasPanelId: 'cp', spot: { rect: { x: 500, y: 40, width: 400, height: 300 }, grows, area: { x: 480, y: 20, width: 440, height: 340 } } }
  beforeEach(() => {
    h.doc = {
      ...createDocument(),
      panels: { cp: { id: 'cp', type: 'canvas', title: 'Canvas', fields: {}, canvasId: 'c' } },
      canvases: { c: { id: 'c', nodes: {}, areas: { a: { id: 'a', rect: area, title: 'API' } }, notes: {}, skills: {} } },
    }
  })
  const areas = () => Object.values(h.doc.canvases.c.areas)

  it('grows the full area and puts the new thing exactly there', () => {
    const at = atSpot('ws', placement, (at) => at)
    expect(at).toMatchObject({ canvasId: 'c', rect: { origin: { x: 500, y: 40 }, size: { width: 400, height: 300 } } })
    expect(areas()).toEqual([{ id: 'a', rect: grows.to, title: 'API' }])
  })

  it('adds the suggested area only when the person took it', () => {
    atSpot('ws', { ...placement, takeArea: true }, () => 'id')
    expect(areas().map((a) => a.rect)).toContainEqual({ origin: { x: 480, y: 20 }, size: { width: 440, height: 340 } })
  })

  it('takes the room back when nothing was created', () => {
    expect(atSpot('ws', { ...placement, takeArea: true }, () => null)).toBeNull()
    expect(areas()).toEqual([{ id: 'a', rect: area, title: 'API' }])
  })

  it('offers the spots every client offers', () => {
    const node = { id: 'n1', rect: { origin: { x: 40, y: 40 }, size: { width: 400, height: 300 } }, dock: { kind: 'stack' as const, id: 's1', panels: ['a'] } }
    h.doc.canvases.c.nodes.n1 = node
    h.doc.panels.a = { id: 'a', type: 'terminal', title: 'a', fields: {} }
    const visible = { x: 0, y: 0, width: 1200, height: 800 }
    const plan = planPlacementOn(h.doc, 'cp', terminal, visible)
    const context = placementContext(h.doc, h.doc.canvases.c, terminal, [])
    const size = PANEL_DEFINITIONS.find((d) => d.type === 'terminal')!.defaultSize
    const shared = planSpots(context, terminal, size, { offset: { x: -0, y: -0 }, zoom: 1, containerSize: { width: 1200, height: 800 } })
    expect(plan && 'pick' in plan && plan.pick.map((s) => [s.rect.x, s.rect.y])).toEqual(shared.kind === 'pick' && shared.candidates.map((c) => [c.point.x, c.point.y]))
  })

  it('points anywhere clear of what is there', () => {
    const spot = freeSpotOn(h.doc, 'cp', terminal, { x: 3000, y: 3000 })
    expect(spot?.rect.x).toBeGreaterThan(2000)
  })
})
