import { describe, expect, it } from 'vitest'
import { panelDefinition } from '@panels/definitions'
import type { PanelRecord } from '@workspace/document/contract'
import { panelReference, relationGraph, relationGraphPanels, relationGraphRelationIds, relationHighlight, relationTargetIds, type RelationGraphNode } from './graph'

const roleOf = (type: string) => panelDefinition(type)?.relation
const TYPES: Record<string, PanelRecord['type']> = { t: 'terminal', e: 'editor', b: 'browser', r: 'review', x: 'editor' }
// A panel's type is its id's first letter.
const panelOf = (id: string): PanelRecord | undefined =>
  id === 'gone' ? undefined : { id, type: TYPES[id[0]], title: id, fields: {} }
const rel = (from: string, to: string) => ({ id: `${from}-${to}`, fromPanelId: from, toPanelId: to })
const shape = (nodes: RelationGraphNode[]): unknown[] =>
  nodes.map((node) => (node.repeat ? `${node.panel.id}*` : node.next.length ? [node.panel.id, shape(node.next)] : node.panel.id))

describe('panel connections', () => {
  it('lists the panels a panel points to, in relation order', () => {
    const relations = [rel('a', 'b'), rel('c', 'a'), rel('a', 'd'), rel('b', 'c')]
    expect(relationTargetIds('a', relations)).toEqual(['b', 'd'])
    expect(relationTargetIds('missing', relations)).toEqual([])
  })

  it('walks the relations from an execution panel, in their direction', () => {
    const relations = [rel('t1', 'e1'), rel('e1', 'b1'), rel('e2', 't1'), rel('b2', 'e1')]
    expect(shape(relationGraph('t1', relations, panelOf, roleOf))).toEqual([['e1', ['b1']]])
  })

  it('includes an execution panel it reaches and stops there', () => {
    const relations = [rel('t1', 'e1'), rel('e1', 't2'), rel('t2', 'b1'), rel('t1', 't3'), rel('t3', 'e2')]
    expect(shape(relationGraph('t1', relations, panelOf, roleOf))).toEqual([['e1', ['t2']], 't3'])
    expect(shape(relationGraph('t2', relations, panelOf, roleOf))).toEqual(['b1'])
  })

  it('lists a panel reached twice once, leaves out the source and missing panels', () => {
    const relations = [rel('t1', 'e1'), rel('e1', 'b1'), rel('t1', 'b1'), rel('b1', 't1'), rel('b1', 'e1'), rel('e1', 'gone')]
    const graph = relationGraph('t1', relations, panelOf, roleOf)
    expect(shape(graph)).toEqual([['e1', [['b1', ['e1*']]]], 'b1*'])
    expect(relationGraphPanels(graph).map((panel) => panel.id)).toEqual(['e1', 'b1'])
  })

  it('has no graph from a panel that takes no prompts', () => {
    expect(relationGraph('e1', [rel('e1', 'b1')], panelOf, roleOf)).toEqual([])
  })

  it('carries the relation each panel was reached by, those reaching a repeat included', () => {
    const relations = [rel('t1', 'e1'), rel('e1', 'b1'), rel('t1', 'b1'), rel('b1', 't1'), rel('e1', 'gone')]
    expect(relationGraphRelationIds(relationGraph('t1', relations, panelOf, roleOf))).toEqual(['t1-e1', 'e1-b1', 't1-b1'])
  })

  it('walks from any panel by the same rule when asked', () => {
    const relations = [rel('e1', 'b1'), rel('b1', 't1'), rel('t1', 'e2'), rel('b2', 'e1')]
    expect(shape(relationGraph('e1', relations, panelOf, roleOf, { fromAnyPanel: true }))).toEqual([['b1', ['t1']]])
  })

  it('lights up the selected panels\' graphs up to the next execution panel', () => {
    // t1 -> b1 -> e1 -> t2 -> x1: x1 belongs to t2's graph, not t1's.
    const relations = [rel('t1', 'b1'), rel('b1', 'e1'), rel('e1', 't2'), rel('t2', 'x1'), rel('e2', 't1')]
    const lit = relationHighlight(['t1'], relations, panelOf, roleOf)
    expect([...lit.panelIds]).toEqual(['b1', 'e1', 't2'])
    // The incoming e2 -> t1 is not part of it.
    expect([...lit.relationIds]).toEqual(['t1-b1', 'b1-e1', 'e1-t2'])
    const fromEditor = relationHighlight(['b1'], relations, panelOf, roleOf)
    expect([...fromEditor.relationIds]).toEqual(['b1-e1', 'e1-t2'])
  })

  it('identifies an editor by title, ID and file path without embedding terminal controls', () => {
    const panel = { id: 'editor-1', type: 'editor' as const, title: 'Draft\r\n', fields: { filePath: '/repo/.cate/tmp/draft.md' } }
    expect(panelReference(panel, roleOf)).toBe(
      '"Draft\\r\\n" (editor, panel editor-1, "/repo/.cate/tmp/draft.md")',
    )
  })
})
