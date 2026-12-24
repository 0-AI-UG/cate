import { describe, expect, it } from 'vitest'
import { panelDefinition } from '@panels/definitions'
import { createDocument, panelEnd, type PanelRecord, type RelationEnd, type WorkspaceDocument } from '@workspace/document/contract'
import { contextFlow, flowDocument, flowSources, newRelationProblem, panelReference, relationBetween, relationHighlight, relationsAfterReplace } from './flow'

const roleOf = (type: string) => panelDefinition(type)?.relation
const isPlaceholder = (type: string) => type === 'surface'
const TYPES: Record<string, PanelRecord['type']> = { t: 'terminal', e: 'editor', b: 'browser', s: 'surface' }
/** `t1` a terminal, `e1` an editor, `n1` a note, `k1` a skill, `a1.in` and `a1.out` area
 *  ports. */
const end = (name: string): RelationEnd => {
  const [id, port] = name.split('.')
  if (id[0] === 'a') return { kind: 'area', id, port: port as 'in' | 'out' }
  return id[0] === 'n' ? { kind: 'note', id } : id[0] === 'k' ? { kind: 'skill', id } : panelEnd(id)
}
const rel = (from: string, to: string) => ({ id: `${from}-${to}`, from: end(from), to: end(to) })
const into = (id: string, relations: ReturnType<typeof rel>[]) => contextFlow(panelEnd(id), relations, 'in')
const names = (flow: ReturnType<typeof into>) => flow.ends.map(({ end: e, direct }) => `${e.id}${direct ? '' : '*'}`)

const rect = (x: number, y: number, width = 100, height = 100) => ({ origin: { x, y }, size: { width, height } })

/** Area a1 (0..1000) holds t1, e1, n1 and area a2 (with t3); the rest is
 *  outside. */
function world(): WorkspaceDocument {
  const at: Record<string, [number, number]> = { t1: [100, 100], e1: [300, 100], t2: [2000, 0], e2: [2000, 300], s1: [2000, 600], t3: [620, 620] }
  const ids = Object.keys(at)
  return {
    ...createDocument(),
    panels: Object.fromEntries(ids.map((id) => [id, { id, type: TYPES[id[0]], title: id, fields: {} }])),
    canvases: {
      c: {
        id: 'c',
        nodes: Object.fromEntries(ids.map((id) => [id, { id, rect: rect(...at[id]), dock: { kind: 'stack' as const, id: `s-${id}`, panels: [id] } }])),
        areas: { a1: { id: 'a1', title: 'Outer', rect: rect(0, 0, 1000, 1000) }, a2: { id: 'a2', title: 'Inner', rect: rect(600, 600, 300, 300) } },
        notes: { n1: { id: 'n1', text: 'x', rect: rect(100, 400) }, n2: { id: 'n2', text: 'y', rect: rect(3000, 0) } },
        skills: { k1: { id: 'k1', names: ['pdf'], rect: rect(100, 600) } },
      },
    },
  }
}

describe('context flow', () => {
  it('holds what points at a panel, in relation order', () => {
    const relations = [rel('e1', 't1'), rel('t1', 't2'), rel('n1', 't1')]
    expect(names(into('t1', relations))).toEqual(['e1', 'n1'])
    expect(names(contextFlow(panelEnd('t1'), relations, 'out'))).toEqual(['t2'])
  })

  it('stops at an agent: its own sources are not handed on', () => {
    expect(names(into('t2', [rel('e1', 't1'), rel('t1', 't2')]))).toEqual(['t1'])
  })

  it('passes n sources through an area port to n panels, and on through chained areas', () => {
    const relations = [rel('e2', 'a1.in'), rel('n2', 'a1.in'), rel('a1.in', 't1'), rel('a1.in', 'a2.in'), rel('a2.in', 't3')]
    expect(names(into('t1', relations))).toEqual(['e2*', 'n2*'])
    expect(names(into('t3', relations))).toEqual(['e2*', 'n2*'])
    expect(names(contextFlow(panelEnd('e2'), relations, 'out'))).toEqual(['t1*', 't3*'])
  })

  it('keeps the two ports of an area apart', () => {
    expect(names(into('t1', [rel('e1', 'a1.out'), rel('a1.in', 't1')]))).toEqual([])
  })

  it('lists an end once, direct when one of its lines is, and survives cycles', () => {
    const relations = [rel('e1', 'a1.in'), rel('a1.in', 'a2.in'), rel('a2.in', 'a1.in'), rel('a1.in', 't1'), rel('e1', 't1'), rel('t1', 'a1.in')]
    expect(names(into('t1', relations))).toEqual(['e1'])
  })

  it('gives what still exists, each with its name: no gone end, no empty note', () => {
    const doc = world()
    doc.canvases.c.notes = { n1: { ...doc.canvases.c.notes.n1, text: ' Use pnpm\nnot npm\n', author: 'Anna' }, n2: { ...doc.canvases.c.notes.n2, text: ' \n' } }
    const flow = into('t1', [rel('n1', 't1'), rel('n2', 't1'), rel('e9', 't1'), rel('e2', 'a1.in'), rel('k1', 'a1.in'), rel('a1.in', 't1')])
    expect(flowSources(flow, flowDocument(doc))).toEqual([
      { end: end('n1'), direct: true, key: 'note:n1', name: 'Use pnpm', content: { note: 'Use pnpm\nnot npm', author: 'Anna' }, shared: false },
      { end: end('e2'), direct: false, key: 'panel:e2', name: 'e2', content: { panel: doc.panels.e2 }, shared: false },
      { end: end('k1'), direct: false, key: 'skill:k1:pdf', name: 'pdf', content: { skill: 'pdf' }, shared: false },
    ])
  })

  it('gives every skill of a list, and one reached twice once, by its own line', () => {
    const doc = world()
    doc.canvases.c.skills = { k1: { id: 'k1', names: ['pdf', 'docx', 'xlsx'], rect: rect(100, 600) }, k2: { id: 'k2', names: ['pdf'], rect: rect(400, 600) } }
    const given = (...relations: ReturnType<typeof rel>[]) => flowSources(into('t1', relations), flowDocument(doc)).map(({ key, direct, shared }) => [key, direct, shared])
    expect(given(rel('k1', 't1'))).toEqual([['skill:k1:pdf', true, true], ['skill:k1:docx', true, true], ['skill:k1:xlsx', true, true]])
    expect(given(rel('k1', 'a1.in'), rel('a1.in', 't1'), rel('k2', 't1'))).toEqual([['skill:k1:docx', false, true], ['skill:k1:xlsx', false, true], ['skill:k2:pdf', true, false]])
  })

  it('lights up the lines to and from a selected panel or item, through ports', () => {
    const relations = [rel('e2', 'a1.in'), rel('a1.in', 't1'), rel('t1', 't2'), rel('t2', 't3')]
    const lit = relationHighlight([end('t1')], relations)
    expect(lit.ends.map(({ id }) => id)).toEqual(['e2', 't2'])
    expect([...lit.relationIds]).toEqual(['a1.in-t1', 'e2-a1.in', 't1-t2'])
    expect(relationHighlight([end('n1')], [rel('n1', 'a1.in'), ...relations]).ends).toEqual([end('t1')])
    expect(relationHighlight([end('t1')], [rel('n1', 't1')]).ends).toEqual([end('n1')])
  })
})

describe('what can be connected', () => {
  const between = (a: string, b: string) => {
    const ends = relationBetween(world(), roleOf, end(a), end(b), isPlaceholder)
    return ends && `${[ends.from, ends.to].map((e) => (e.kind === 'area' ? `${e.id}.${e.port}` : e.id)).join(' > ')}`
  }

  it('lets context flow into terminals and areas only', () => {
    const problem = (from: string, to: string) => newRelationProblem(world(), roleOf, end(from), end(to))
    expect(problem('e1', 't1')).toBeNull()
    expect(problem('t1', 't2')).toBeNull()
    expect(problem('n1', 'a1.in')).toBeNull()
    expect(problem('t1', 'e1')).not.toBeNull()
    expect(problem('n1', 'e1')).not.toBeNull()
    expect(problem('k1', 't1')).toBeNull()
    expect(problem('k1', 'a1.in')).toBeNull()
    expect(problem('t1', 'k1')).not.toBeNull()
    expect(problem('t1', 'n1')).not.toBeNull()
    expect(problem('t1', 't1')).not.toBeNull()
    expect(problem('t1', 's1')).not.toBeNull()
  })

  it('runs a line the way it was dragged, or the only way it can', () => {
    expect(between('t1', 't2')).toBe('t1 > t2')
    expect(between('t2', 't1')).toBe('t2 > t1')
    expect(between('e1', 't1')).toBe('e1 > t1')
    expect(between('t1', 'e1')).toBe('e1 > t1')
    expect(between('t1', 'n1')).toBe('n1 > t1')
    expect(between('t1', 'k1')).toBe('k1 > t1')
    expect(between('e1', 'e2')).toBeNull()
    expect(between('n1', 'n2')).toBeNull()
  })

  it('runs through a port from left to right, whichever end the drag starts at', () => {
    for (const [a, b, way] of [
      ['t2', 'a1.in', 't2 > a1.in'], ['t1', 'a1.in', 'a1.in > t1'],
      ['t1', 'a1.out', 't1 > a1.out'], ['t2', 'a1.out', 'a1.out > t2'],
      ['a1.in', 'a2.in', 'a1.in > a2.in'], ['a2.out', 'a1.out', 'a2.out > a1.out'],
    ]) {
      expect(between(a, b)).toBe(way)
      expect(between(b, a)).toBe(way)
    }
  })

  it('asks the one membership rule what is inside: nested areas with one center, overlapping ones', () => {
    const doc = world()
    const { areas, nodes } = doc.canvases.c
    const way = (a: string, b: string) => {
      const line = relationBetween(doc, roleOf, end(a), end(b))!
      return `${line.from.id} > ${line.to.id}`
    }
    areas.a2.rect = rect(250, 250, 500, 500)
    expect(way('a2.out', 'a1.out')).toBe('a2 > a1')
    expect(way('a1.out', 'a2.out')).toBe('a2 > a1')
    expect(way('a2.in', 'a1.in')).toBe('a1 > a2')
    // t3 lies in both, so it is in the smaller one, which is not in the other.
    areas.a2.rect = rect(600, 600, 900, 900)
    nodes.t3.rect = rect(700, 700)
    expect(way('t3', 'a1.in')).toBe('t3 > a1')
    expect(way('t3', 'a2.in')).toBe('a2 > t3')
  })

  it('turns a placeholder\'s lines round once its type gives instead of receives, or drops them', () => {
    const doc = world()
    const become = (type: PanelRecord['type'], relation: ReturnType<typeof rel>) => {
      const record = { ...doc.panels.s1, type }
      return relationsAfterReplace({ ...doc, panels: { ...doc.panels, s1: record }, relations: { r: relation } }, roleOf, record)
    }
    expect(become('terminal', rel('t1', 's1'))).toEqual([])
    expect(become('browser', { ...rel('t1', 's1'), fromSide: 'right', toSide: 'left' } as never)).toEqual([
      { kind: 'removeRelation', id: 't1-s1' },
      { kind: 'addRelation', relation: { id: 't1-s1', from: end('s1'), to: end('t1'), fromSide: 'left', toSide: 'right' } },
    ])
    expect(become('browser', rel('n1', 's1'))).toEqual([{ kind: 'removeRelation', id: 'n1-s1' }])
  })
})

it('cuts a long title and address when asked to', () => {
  const panel = { id: 'b1', type: 'browser' as const, title: 'abcdef', fields: { url: 'https://docs.dev/' } }
  expect(panelReference(panel, roleOf, 5)).toBe('"abcde…" (browser, panel b1, "https…")')
})

it('identifies an editor by title, ID and file path without embedding terminal controls', () => {
  const panel = { id: 'editor-1', type: 'editor' as const, title: 'Draft\r\n', fields: { filePath: '/repo/.cate/tmp/draft.md' } }
  expect(panelReference(panel, roleOf)).toBe('"Draft\\r\\n" (editor, panel editor-1, "/repo/.cate/tmp/draft.md")')
})
