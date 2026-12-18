import { describe, expect, it } from 'vitest'
import { applyOp, createDocument, MAIN_WINDOW, panelEnd, type DocBatch, type DocChange, type WorkspaceDocument } from '@workspace/document/contract'
import { panelDefinition } from '@panels/definitions'
import { connect, disconnectSource, relationTargets, removeRelation, setRelationContextMode, type RelationDocument } from './edits'

const roleOf = (type: string) => panelDefinition(type)?.relation

function storeWith(...ids: string[]): RelationDocument & { doc: WorkspaceDocument } {
  const store = {
    doc: createDocument(),
    getSnapshot: () => store.doc,
    propose(change: DocChange | DocBatch) {
      const result = applyOp(store.doc, change)
      if (result.error) return { ok: false }
      store.doc = result.doc
      return { ok: true }
    },
  }
  for (const id of ids) {
    store.propose({
      kind: 'addPanel',
      record: { id, type: id.startsWith('surface') ? 'surface' : id.startsWith('editor') ? 'editor' : 'terminal', title: id, fields: {} },
      at: { to: 'window', windowId: MAIN_WINDOW },
    })
  }
  return store
}

const a = panelEnd('a')
const b = panelEnd('b')

describe('relation edits', () => {
  it('connects two ends, then moves the line for the same pair', () => {
    const store = storeWith('a', 'b')
    const id = connect(store, roleOf, a, b)
    expect(id).not.toBeNull()
    expect(connect(store, roleOf, a, b, { a: 'right', b: 'left' })).toBe(id)
    expect(Object.values(store.doc.relations)).toEqual([{ id, from: a, to: b, fromSide: 'right', toSide: 'left' }])
  })

  it('gives both directions between two terminals a line each', () => {
    const store = storeWith('a', 'b')
    connect(store, roleOf, a, b)
    connect(store, roleOf, b, a)
    expect(Object.values(store.doc.relations).map(({ from, to }) => [from.id, to.id])).toEqual([['a', 'b'], ['b', 'a']])
  })

  it('turns the line, sides included, when only that way something receives', () => {
    const store = storeWith('a', 'editor')
    const id = connect(store, roleOf, a, panelEnd('editor'), { a: 'right', b: 'left' })
    expect(Object.values(store.doc.relations)).toEqual([{ id, from: panelEnd('editor'), to: a, fromSide: 'left', toSide: 'right' }])
  })

  it('refuses a panel relating to itself or to a missing panel', () => {
    const store = storeWith('a')
    expect(connect(store, roleOf, a, a)).toBeNull()
    expect(connect(store, roleOf, a, panelEnd('gone'))).toBeNull()
  })

  it('removes connections and sets the context mode', () => {
    const store = storeWith('a', 'b')
    const id = connect(store, roleOf, a, b)!
    expect(setRelationContextMode(store, 'a', 'always')).toBe(true)
    expect(store.doc.panels.a.fields.relationContextMode).toBe('always')
    expect(removeRelation(store, id)).toBe(true)
    expect(store.doc.relations).toEqual({})
  })

  it('disconnects a source, leaving the line back', () => {
    const store = storeWith('a', 'b')
    const kept = connect(store, roleOf, a, b)
    connect(store, roleOf, b, a)
    expect(disconnectSource(store, 'a', b)).toBe(true)
    expect(Object.keys(store.doc.relations)).toEqual([kept])
    expect(disconnectSource(store, 'a', b)).toBe(false)
  })

  it('offers panels that can be connected and are not yet', () => {
    const store = storeWith('a', 'b', 'editor', 'editor2', 'surface')
    const offered = (id: string) => relationTargets(store.doc, panelEnd(id), roleOf).map((p) => p.id)
    expect(offered('a')).toEqual(['b', 'editor', 'editor2'])
    expect(offered('editor')).toEqual(['a', 'b'])
    expect(offered('surface')).toEqual([])
    connect(store, roleOf, a, b)
    expect(offered('a')).toEqual(['editor', 'editor2'])
    expect(connect(store, roleOf, a, panelEnd('surface'))).toBeNull()
    expect(connect(store, roleOf, a, panelEnd('surface'), undefined, (type) => type === 'surface')).not.toBeNull()
  })
})
