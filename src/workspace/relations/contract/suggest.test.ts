import { describe, expect, it } from 'vitest'
import { rect, type Rect } from '@workspace/canvas/contract'
import { applyOp, createDocument, MAIN_WINDOW, type DocChange, type PanelType, type RelationEnd, type WorkspaceDocument } from '@workspace/document/contract'
import type { RelationRoleOf } from './flow'
import { suggestArea, suggestLinks } from './suggest'

const C = 'c'
const roleOf: RelationRoleOf = (type) => type === 'terminal' ? { execution: true } : type === 'canvas' ? undefined : {}
const panel = (id: string, x: number, y: number, type: PanelType = 'terminal'): DocChange => ({
  kind: 'addPanel', record: { id, type, title: id, fields: {} },
  at: { to: 'canvas', canvasId: C, nodeId: `n-${id}`, stackId: `s-${id}`, rect: rect(x, y, 640, 400) },
})
const note = (id: string, x: number, y: number): DocChange => ({ kind: 'addNote', canvasId: C, note: { id, rect: rect(x, y, 240, 160), text: '' } })
const p = (id: string): RelationEnd => ({ kind: 'panel', id })
const line = (from: RelationEnd, to: RelationEnd): DocChange => ({ kind: 'addRelation', relation: { id: `${from.id}-${to.id}`, from, to } })
function doc(...changes: DocChange[]): WorkspaceDocument {
  const result = applyOp(createDocument(), { kind: 'batch', changes: [
    { kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'cv', canvasId: C, fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } }, ...changes,
  ] })
  if (result.error) throw new Error(result.error.message)
  return result.doc
}
const links = (d: WorkspaceDocument, thing: Parameters<typeof suggestLinks>[3], spot: Rect, origin: RelationEnd) => suggestLinks(d, d.canvases[C], roleOf, thing, spot, [origin])

describe('suggestLinks', () => {
  it('connects a note, a skill and what an agent works on to the selected agent, not to another', () => {
    const d = doc(panel('t', 0, 0), panel('other', 0, 2000))
    expect(links(d, { kind: 'note' }, rect(-280, 0, 240, 160), p('t'))).toEqual([p('t')])
    expect(links(d, { kind: 'skill' }, rect(-280, 0, 240, 40), p('t'))).toEqual([p('t')])
    expect(links(d, { kind: 'panel', type: 'browser' }, rect(680, 0, 640, 400), p('t'))).toEqual([p('t')])
  })

  it('connects a note for a selected note to the agent that one is for', () => {
    const d = doc(panel('t', 0, 0), note('n', -280, 0), line({ kind: 'note', id: 'n' }, p('t')))
    expect(links(d, { kind: 'note' }, rect(-280, 200, 240, 160), { kind: 'note', id: 'n' })).toEqual([p('t')])
  })

  it('leaves terminals beside each other alone', () => {
    expect(links(doc(panel('t', 0, 0), panel('u', 680, 0)), { kind: 'panel', type: 'terminal' }, rect(1360, 0, 640, 400), p('u'))).toEqual([])
  })

  it('never suggests what cannot be connected', () => {
    expect(links(doc(panel('b', 0, 0, 'browser')), { kind: 'note' }, rect(-280, 0, 240, 160), p('b'))).toEqual([])
  })
})

describe('suggestArea', () => {
  const group = [panel('t', 0, 0), note('n', -280, 0), line({ kind: 'note', id: 'n' }, p('t'))]
  const area: DocChange = { kind: 'addArea', canvasId: C, area: { id: 'a', rect: rect(-400, 2000, 2000, 800), title: 'a' } }
  const suggested = (d: WorkspaceDocument, spot = rect(680, 0, 640, 400)) => suggestArea(d, d.canvases[C], roleOf, spot, [p('t')])

  it('goes around an agent with all it is connected to, where the canvas has areas', () => {
    expect(suggested(doc(...group, area, panel('u', 0, 2100)))).toEqual(rect(-320, -40, 1680, 480))
  })

  it('is not suggested inside an area, nor around something foreign', () => {
    expect(suggested(doc(...group, { kind: 'addArea', canvasId: C, area: { id: 'b', rect: rect(-400, -100, 2000, 800), title: 'b' } }))).toBeNull()
    expect(suggested(doc(...group, area, panel('foreign', 680, 0)), rect(1360, 0, 640, 400))).toBeNull()
  })
})
