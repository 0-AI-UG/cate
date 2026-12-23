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
    const offered = (id: string) => relationTargets(store.doc, panelEnd(id), roleOf).map((t) => t.end.id)
    expect(offered('a')).toEqual(['b', 'editor', 'editor2'])
    expect(offered('editor')).toEqual(['a', 'b'])
    expect(offered('surface')).toEqual([])
    connect(store, roleOf, a, b)
    expect(offered('a')).toEqual(['editor', 'editor2'])
    expect(connect(store, roleOf, a, panelEnd('surface'))).toBeNull()
    expect(connect(store, roleOf, a, panelEnd('surface'), undefined, (type) => type === 'surface')).not.toBeNull()
  })

  it('offers a skill on a canvas once, and no more once it is connected', () => {
    const store = storeWith('a', 'editor')
    const rect = { origin: { x: 0, y: 0 }, size: { width: 200, height: 40 } }
    store.propose({ kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'cv', canvasId: 'c', fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } })
    for (const id of ['one', 'two']) store.propose({ kind: 'addSkill', canvasId: 'c', skill: { id, names: ['pdf'], rect } })
    const offered = (id: string) => relationTargets(store.doc, panelEnd(id), roleOf).filter((t) => t.end.kind === 'skill')
    expect(offered('a')).toEqual([{ end: { kind: 'skill', id: 'one' }, label: 'Skill pdf' }])
    expect(offered('editor')).toEqual([])
    connect(store, roleOf, a, { kind: 'skill', id: 'one' })
    expect(offered('a')).toEqual([])
    expect(relationTargets(store.doc, { kind: 'skill', id: 'two' }, roleOf).map((t) => t.label)).toEqual(['a'])
  })
})
