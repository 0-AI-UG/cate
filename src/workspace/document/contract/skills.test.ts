import { describe, expect, it } from 'vitest'
import { rect } from '@workspace/canvas/contract'
import { applyOp } from './apply'
import { invertOp } from './invert'
import type { DocChange } from './ops'
import { createDocument, MAIN_WINDOW, type RelationEnd, type WorkspaceDocument } from './schema'
import { validateDocument } from './serialize'
import { mergeSkills, skillPlacements, skillSize, takeSkillOut } from './skills'

const C = 'c'
const skillEnd = (id: string): RelationEnd => ({ kind: 'skill', id })
const panel = (id: string): RelationEnd => ({ kind: 'panel', id })

function ok(doc: WorkspaceDocument, ...changes: DocChange[]): WorkspaceDocument {
  const result = applyOp(doc, { kind: 'batch', changes })
  if (result.error) throw new Error(result.error.message)
  expect(validateDocument(result.doc)).toBeNull()
  return result.doc
}

/** A canvas with terminals t1 and t2, the list `l` (pdf, docx) and `s` (pdf,
 *  xlsx); both give to t1, only `s` to t2. */
function world(): WorkspaceDocument {
  const terminal = (id: string, x: number): DocChange => ({
    kind: 'addPanel', record: { id, type: 'terminal', title: id, fields: {} },
    at: { to: 'canvas', canvasId: C, nodeId: `n-${id}`, stackId: `k-${id}`, rect: rect(x, 0, 200, 100) },
  })
  return ok(createDocument(),
    { kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'cv', canvasId: C, fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } },
    terminal('t1', 0), terminal('t2', 400),
    { kind: 'addSkill', canvasId: C, skill: { id: 'l', rect: rect(0, 400, 1, 1), names: ['pdf', 'docx'] } },
    { kind: 'addSkill', canvasId: C, skill: { id: 's', rect: rect(400, 400, 1, 1), names: ['pdf', 'xlsx'] } },
    { kind: 'addRelation', relation: { id: 'l1', from: skillEnd('l'), to: panel('t1') } },
    { kind: 'addRelation', relation: { id: 's1', from: skillEnd('s'), to: panel('t1') } },
    { kind: 'addRelation', relation: { id: 's2', from: skillEnd('s'), to: panel('t2') } })
}

const undone = (doc: WorkspaceDocument, changes: DocChange[]) => {
  let id = 0
  return ok(ok(doc, ...changes), ...invertOp(doc, { kind: 'batch', changes }, () => `new-${id++}`))
}

describe('a list of skills on a canvas', () => {
  it('is as tall as it has skills', () => {
    const { l } = world().canvases[C].skills
    expect(l.rect).toEqual({ origin: { x: 0, y: 400 }, size: skillSize(2) })
    expect(skillSize(3).height).toBeGreaterThan(skillSize(2).height)
  })

  it('takes in another item: each skill once, and every line either had', () => {
    const doc = world()
    const merged = ok(doc, ...mergeSkills(doc, 's', 'l'))
    expect(merged.canvases[C].skills).toEqual({ l: { id: 'l', names: ['pdf', 'docx', 'xlsx'], rect: { origin: { x: 0, y: 400 }, size: skillSize(3) } } })
    expect(Object.values(merged.relations).map(({ from, to }) => [from.id, to.id])).toEqual([['l', 't1'], ['l', 't2']])
    expect(undone(doc, mergeSkills(doc, 's', 'l'))).toEqual(doc)
    expect(mergeSkills(doc, 's', 's')).toEqual([])
    expect(mergeSkills(doc, 's', 'gone')).toEqual([])
  })

  it('gives up one skill and keeps its lines, and goes with its last', () => {
    const doc = world()
    const one = ok(doc, ...takeSkillOut(doc, 'l', 'pdf'))
    expect(one.canvases[C].skills.l).toMatchObject({ names: ['docx'], rect: { size: skillSize(1) } })
    expect(one.relations.l1).toBeDefined()
    expect(undone(doc, takeSkillOut(doc, 'l', 'pdf'))).toEqual(doc)
    const none = ok(one, ...takeSkillOut(one, 'l', 'docx'))
    expect(none.canvases[C].skills.l).toBeUndefined()
    expect(none.relations.l1).toBeUndefined()
  })

  it('is found by each of its skills', () => {
    expect(skillPlacements(world(), 'pdf').map(({ id }) => id)).toEqual(['l', 's'])
    expect(skillPlacements(world(), 'docx').map(({ id }) => id)).toEqual(['l'])
  })
})
