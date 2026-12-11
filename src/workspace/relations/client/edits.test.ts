import { describe, expect, it } from 'vitest'
import { applyOp, createDocument, MAIN_WINDOW, type DocBatch, type DocChange, type WorkspaceDocument } from '@workspace/document/contract'
import { panelDefinition } from '@panels/definitions'
import { addRelation, disconnectPanels, relationTargets, removeRelation, setRelationContextMode, type RelationDocument } from './edits'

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
      record: { id, type: id.startsWith('surface') ? 'surface' : 'terminal', title: id, fields: {} },
      at: { to: 'stack', dock: { windowId: MAIN_WINDOW }, stackId: 's1' },
    })
  }
  return store
}

describe('relation edits', () => {
  it('adds a relation, then re-points it for the same pair', () => {
    const store = storeWith('a', 'b')
    const id = addRelation(store, roleOf, 'a', 'b')
    expect(id).not.toBeNull()
    expect(addRelation(store, roleOf, 'a', 'b', 'right', 'left')).toBe(id)
    expect(Object.values(store.doc.relations)).toEqual([{ id, fromPanelId: 'a', toPanelId: 'b', fromSide: 'right', toSide: 'left' }])
  })

  it('turns a relation around when the pair is connected the other way', () => {
    const store = storeWith('a', 'b')
    const id = addRelation(store, roleOf, 'a', 'b', 'right', 'left')!
    store.propose({ kind: 'updateRelation', id, patch: { waypoint: { x: 5, y: 6 } } })
    expect(addRelation(store, roleOf, 'b', 'a', 'top')).toBe(id)
    expect(Object.values(store.doc.relations)).toEqual([{ id, fromPanelId: 'b', toPanelId: 'a', fromSide: 'top', waypoint: { x: 5, y: 6 } }])
    expect(addRelation(store, roleOf, 'a', 'b')).toBe(id)
    expect(Object.values(store.doc.relations)).toEqual([{ id, fromPanelId: 'a', toPanelId: 'b', waypoint: { x: 5, y: 6 } }])
  })

  it('refuses a panel relating to itself or to a missing panel', () => {
    const store = storeWith('a')
    expect(addRelation(store, roleOf, 'a', 'a')).toBeNull()
    expect(addRelation(store, roleOf, 'a', 'gone')).toBeNull()
  })

  it('removes connections and sets the context mode', () => {
    const store = storeWith('a', 'b')
    const id = addRelation(store, roleOf, 'a', 'b')!
    expect(setRelationContextMode(store, 'a', 'always')).toBe(true)
    expect(store.doc.panels.a.fields.relationContextMode).toBe('always')
    expect(removeRelation(store, id)).toBe(true)
    expect(store.doc.relations).toEqual({})
  })

  it('disconnects a pair in either direction, leaving other connections', () => {
    const store = storeWith('a', 'b', 'c')
    addRelation(store, roleOf, 'b', 'a')
    const kept = addRelation(store, roleOf, 'a', 'c')
    disconnectPanels(store, 'a', 'b')
    expect(Object.keys(store.doc.relations)).toEqual([kept])
  })

  it('allows cycles and only offers unconnected panels', () => {
    const store = storeWith('a', 'b', 'c')
    addRelation(store, roleOf, 'a', 'b')
    addRelation(store, roleOf, 'b', 'c')
    expect(relationTargets(store.doc, 'c', roleOf).map((p) => p.id)).toEqual(['a'])
    expect(relationTargets(store.doc, 'a', roleOf).map((p) => p.id)).toEqual(['c'])
    expect(addRelation(store, roleOf, 'c', 'a')).not.toBeNull()
  })

  it('leaves out panels without a relation role', () => {
    const store = storeWith('a', 'b', 'surface')
    expect(relationTargets(store.doc, 'a', roleOf).map((p) => p.id)).toEqual(['b'])
    expect(relationTargets(store.doc, 'surface', roleOf)).toEqual([])
    expect(addRelation(store, roleOf, 'a', 'surface')).toBeNull()
    expect(addRelation(store, roleOf, 'surface', 'a')).toBeNull()
  })
})
