// Where something new goes for what is selected (or opens it), over real
// documents: the area it stays in, the side, the line it joins.

import { describe, expect, it } from 'vitest'
import { areaOfRect, rect, rectContains, rectsOverlap, recommendPlacements, type Rect } from '@workspace/canvas/contract'
import { applyOp } from './apply'
import { NOTE_SIZE } from './areas'
import type { DocChange } from './ops'
import { growthChanges, placementContext, spotFor, type PlacementOrigin, type PlacementSubject } from './placementContext'
import { createDocument, MAIN_WINDOW, type PanelType, type RelationEnd, type WorkspaceDocument } from './schema'

const C = 'c'
const SIZE = { width: 640, height: 400 }
const terminal: PlacementSubject = { kind: 'panel', type: 'terminal' }
const browser: PlacementSubject = { kind: 'panel', type: 'browser' }
const note: PlacementSubject = { kind: 'note' }

const panel = (id: string, x: number, y: number, type: PanelType = 'terminal'): DocChange => ({
  kind: 'addPanel', record: { id, type, title: id, fields: {} },
  at: { to: 'canvas', canvasId: C, nodeId: `n-${id}`, stackId: `s-${id}`, rect: { origin: { x, y }, size: SIZE } },
})
const noteAt = (id: string, x: number, y: number): DocChange => ({ kind: 'addNote', canvasId: C, note: { id, rect: { origin: { x, y }, size: NOTE_SIZE }, text: '' } })
const area = (id: string, ...at: [number, number, number, number]): DocChange => ({ kind: 'addArea', canvasId: C, area: { id, rect: rect(...at), title: id } })
const end = (kind: 'panel' | 'note', id: string): RelationEnd => ({ kind, id })
const line = (from: RelationEnd, to: RelationEnd): DocChange => ({ kind: 'addRelation', relation: { id: `${from.id}-${to.id}`, from, to } })

function doc(...changes: DocChange[]): WorkspaceDocument {
  const result = applyOp(createDocument(), { kind: 'batch', changes: [
    { kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'cv', canvasId: C, fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } },
    ...changes,
  ] })
  if (result.error) throw new Error(result.error.message)
  return result.doc
}

const p = (id: string): PlacementOrigin => ({ kind: 'panel', id })
const sizeOf = (subject: PlacementSubject) => subject.kind === 'panel' ? SIZE : subject.kind === 'note' ? NOTE_SIZE : { width: 400, height: 300 }

/** Every spot offered, as rects, with a view far away from all of it. */
function offered(d: WorkspaceDocument, subject: PlacementSubject, ...origins: PlacementOrigin[]): Rect[] {
  const { space, hints } = placementContext(d, d.canvases[C], subject, origins)
  return recommendPlacements(space, null, sizeOf(subject), { zoom: 1, offset: { x: -90_000, y: 0 }, containerSize: { width: 1200, height: 800 } }, null, undefined, subject.kind !== 'panel', hints)
    .map((c) => ({ origin: c.point, size: c.size }))
}
const best = (d: WorkspaceDocument, subject: PlacementSubject, ...origins: PlacementOrigin[]) => {
  const spot = spotFor(d, d.canvases[C], subject, sizeOf(subject), origins)
  return { origin: spot.point, size: spot.size }
}
/** The document once the best spot has the room it needs, and that spot. */
function placed(d: WorkspaceDocument, subject: PlacementSubject, ...origins: PlacementOrigin[]) {
  const spot = spotFor(d, d.canvases[C], subject, sizeOf(subject), origins)
  const result = applyOp(d, { kind: 'batch', changes: growthChanges(d.canvases[C], spot.grows) })
  return { areas: result.doc.canvases[C].areas, spot: { origin: spot.point, size: spot.size } }
}

describe('what is selected in an area keeps everything new in that area', () => {
  const roomy = [area('a', 0, 0, 2600, 1600), panel('t', 400, 100), noteAt('n', 60, 100)] as const

  it.each([
    ['a panel for a panel', browser, p('t')],
    ['a note for a panel', note, p('t')],
    ['a panel for a note', terminal, { kind: 'note', id: 'n' }],
    ['a note for a note', note, { kind: 'note', id: 'n' }],
    ['an area for a note', { kind: 'area' }, { kind: 'note', id: 'n' }],
    ['a panel for the area itself', browser, { kind: 'area', id: 'a' }],
    ['a note for the area itself', note, { kind: 'area', id: 'a' }],
  ] as [string, PlacementSubject, PlacementOrigin][])('%s: every spot offered is inside', (_, subject, origin) => {
    const d = doc(...roomy, panel('outside', 2700, 0))
    const spots = offered(d, subject, origin)
    expect(spots.length).toBeGreaterThan(1)
    for (const spot of spots) expect(rectContains(d.canvases[C].areas.a.rect, spot)).toBe(true)
  })

  it('also when the lines of what is selected leave the area', () => {
    const d = doc(...roomy, panel('outside', 2700, 0, 'browser'), line(end('panel', 'outside'), end('panel', 't')))
    for (const spot of offered(d, browser, p('t'))) expect(rectContains(d.canvases[C].areas.a.rect, spot)).toBe(true)
  })

  it('a full area grows for it, with the areas around that one', () => {
    const d = doc(area('outer', -40, -80, 800, 600), area('inner', 0, 0, 720, 480), panel('t', 40, 40))
    const { areas, spot } = placed(d, browser, p('t'))
    expect(areaOfRect(Object.values(areas), spot)?.id).toBe('inner')
    expect(rectContains(areas.inner.rect, spot)).toBe(true)
    expect(rectContains(areas.outer.rect, areas.inner.rect)).toBe(true)
  })

  it('a full area with neighbors on the right and below grows the other way', () => {
    const d = doc(area('a', 0, 0, 720, 480), panel('t', 40, 40), panel('right', 760, 40), panel('below', 40, 520))
    const { areas, spot } = placed(d, browser, p('t'))
    expect(rectContains(areas.a.rect, spot)).toBe(true)
    for (const other of ['right', 'below']) expect(rectsOverlap(areas.a.rect, d.canvases[C].nodes[`n-${other}`].rect)).toBe(false)
  })

  it('of an area inside another, the inner one; and what is only in the outer one stays out of the inner', () => {
    const d = doc(area('outer', 0, 0, 4000, 2000), area('inner', 2000, 100, 1800, 1200), panel('in', 2040, 140), panel('out', 100, 100))
    const areas = Object.values(d.canvases[C].areas)
    for (const spot of offered(d, browser, p('in'))) expect(areaOfRect(areas, spot)?.id).toBe('inner')
    for (const spot of offered(d, browser, p('out'))) expect(areaOfRect(areas, spot)?.id).toBe('outer')
    for (const spot of offered(d, browser, { kind: 'area', id: 'outer' })) expect(areaOfRect(areas, spot)?.id).toBe('outer')
  })

  it('panels of two areas selected together: in the area around both, in neither', () => {
    const d = doc(area('outer', 0, 0, 4400, 2400), area('a', 100, 100, 800, 600), area('b', 2000, 100, 800, 600), panel('x', 140, 140), panel('y', 2040, 140))
    for (const spot of offered(d, browser, p('x'), p('y'))) expect(areaOfRect(Object.values(d.canvases[C].areas), spot)?.id).toBe('outer')
  })
})

describe('what is selected outside every area keeps everything new outside', () => {
  it('though the area beside it has room', () => {
    const d = doc(panel('t', 0, 0), area('a', 700, 0, 3000, 2000))
    for (const spot of offered(d, browser, p('t'))) expect(rectsOverlap(spot, d.canvases[C].areas.a.rect)).toBe(false)
  })

  it('and a new area goes beside a selected one, not into it', () => {
    const d = doc(area('a', 0, 0, 1200, 800))
    for (const spot of offered(d, { kind: 'area' }, { kind: 'area', id: 'a' })) expect(rectsOverlap(spot, d.canvases[C].areas.a.rect)).toBe(false)
  })
})

describe('connections say where it goes', () => {
  const agent = panel('t', 0, 0)
  const work = (id: string, x: number, y: number) => [panel(id, x, y, 'browser'), line(end('panel', id), end('panel', 't'))]
  const brief = (id: string, x: number, y: number) => [noteAt(id, x, y), line(end('note', id), end('panel', 't'))]

  it('with none: a panel to the right, a note to the left', () => {
    expect(best(doc(agent), browser, p('t')).origin).toEqual({ x: 680, y: 0 })
    expect(best(doc(agent), note, p('t')).origin).toEqual({ x: -280, y: 0 })
  })

  it('what an agent works on joins the line of what it works on, on whichever side that is', () => {
    expect(best(doc(agent, ...work('a', 680, 0)), browser, p('t')).origin).toEqual({ x: 680, y: 440 })
    expect(best(doc(agent, ...work('a', -680, 0)), browser, p('t')).origin).toEqual({ x: -680, y: 440 })
    expect(best(doc(agent, ...work('a', 0, 440)), browser, p('t')).origin).toEqual({ x: 680, y: 440 })
  })

  it('one more of a line goes on with it, whichever of them is selected', () => {
    const d = doc(agent, ...work('a', 680, 0), ...work('b', 680, 440))
    for (const id of ['a', 'b', 't']) expect(best(d, browser, p(id)).origin).toEqual({ x: 680, y: 880 })
  })

  it('a note joins the notes and skills an agent is given, also for a selected note', () => {
    const d = doc(agent, ...brief('n1', -280, 0), ...brief('n2', -280, 200))
    expect(best(d, note, p('t')).origin).toEqual({ x: -280, y: 400 })
    expect(best(d, note, { kind: 'note', id: 'n1' }).origin).toEqual({ x: -280, y: 400 })
  })

  it('an agent another hands on to goes onward, away from who handed on to that one', () => {
    const handover = (x: number) => doc(agent, panel('u', x, 0), line(end('panel', 't'), end('panel', 'u')))
    expect(best(handover(680), terminal, p('u')).origin).toEqual({ x: 1360, y: 0 })
    expect(best(handover(-680), terminal, p('u')).origin).toEqual({ x: -1360, y: 0 })
  })

  it('an agent with none of its own goes the way the rest of the canvas does', () => {
    const other = (id: string, y: number) => [panel(id, 0, y), panel(`${id}w`, -680, y, 'browser'), line(end('panel', `${id}w`), end('panel', id))]
    expect(best(doc(...other('x', 0), ...other('y', 1000), panel('new', 0, 2000)), browser, p('new')).origin).toEqual({ x: -680, y: 2000 })
  })

  it('stays off a line that runs where it would go', () => {
    const d = doc(agent, panel('far', 1360, 0), line(end('panel', 't'), end('panel', 'far')))
    expect(best(d, browser, p('t')).origin).toEqual({ x: 0, y: 440 })
  })

  it("on an area's way in it goes beside the area, on its way out inside", () => {
    const d = doc(area('a', 0, 0, 1600, 1000), panel('in', 400, 100))
    const skill: PlacementSubject = { kind: 'skill' }
    const { rect: a } = d.canvases[C].areas.a
    expect(best(d, skill, { kind: 'area', id: 'a', port: 'in' }).origin.x).toBeLessThan(a.origin.x)
    expect(rectContains(a, best(d, skill, { kind: 'area', id: 'a', port: 'out' }))).toBe(true)
  })
})
