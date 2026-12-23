import { describe, expect, it } from 'vitest'
import { panelConnectionCurve } from '@workspace/canvas/contract'
import { createDocument, type PanelRecord, type WorkspaceDocument } from '@workspace/document/contract'
import { relationFieldsOf, relationsOf } from './relations'
import { registerPanelDefinitions } from '@client/host'
import { PANEL_DEFINITIONS } from '@panels/definitions'

const record = (id: string): PanelRecord => ({ id, type: 'terminal', title: id, fields: {} })
const stack = (id: string, panels: string[]) => ({ kind: 'stack' as const, id, panels })

function docWith(onCanvas: boolean): WorkspaceDocument {
  const doc = createDocument()
  return {
    ...doc,
    panels: { a: record('a'), b: record('b') },
    canvases: onCanvas
      ? {
          c: {
            id: 'c',
            areas: {},
            notes: {},
            nodes: {
              n1: { id: 'n1', rect: { origin: { x: 0, y: 0 }, size: { width: 400, height: 300 } }, dock: stack('s1', ['a']) },
              n2: { id: 'n2', rect: { origin: { x: 700, y: 500 }, size: { width: 400, height: 300 } }, dock: stack('s2', ['b']) },
            },
          },
        }
      : {},
    relations: { r: { id: 'r', from: { kind: 'panel', id: 'a' }, to: { kind: 'panel', id: 'b' }, fromSide: 'right' } },
  } as WorkspaceDocument
}

describe('relations as the app shows them', () => {
  it('carries the curve the desktop draws, in canvas units', () => {
    const [relation] = relationsOf(docWith(true))
    const curve = panelConnectionCurve(
      { origin: { x: 0, y: 0 }, size: { width: 400, height: 300 } },
      { origin: { x: 700, y: 500 }, size: { width: 400, height: 300 } },
      'right',
    )
    expect(relation.curve).toEqual({ canvasId: 'c', fromId: 'n1', toId: 'n2', ...curve })
  })

  it('has no curve when its panels share no canvas', () => {
    expect(relationsOf(docWith(false))[0].curve).toBeNull()
  })
})

describe('a panel\'s part in relations', () => {
  it('names its context mode and lists what flows to it and where it flows while relations are on', () => {
    registerPanelDefinitions(PANEL_DEFINITIONS)
    const doc = docWith(false)
    expect(relationFieldsOf(doc, doc.panels.a, true)).toEqual({ relatable: true, execution: true, contextMode: 'auto', contextModeLabel: 'Auto', connected: [], flowsTo: ['b'] })
    expect(relationFieldsOf(doc, doc.panels.b, true)).toMatchObject({ connected: [{ end: { kind: 'panel', id: 'a' }, title: 'a', direct: true }], flowsTo: [] })
    expect(relationFieldsOf(doc, doc.panels.a, false)).toMatchObject({ connected: [], flowsTo: [] })
  })

  it('names a note by its first line, what comes through an area as not direct, and leaves out an empty note', () => {
    registerPanelDefinitions(PANEL_DEFINITIONS)
    const rect = { origin: { x: 0, y: 0 }, size: { width: 10, height: 10 } }
    const port = { kind: 'area' as const, id: 'ar', port: 'in' as const }
    const base = docWith(true)
    const doc: WorkspaceDocument = {
      ...base,
      canvases: { c: { ...base.canvases.c, skills: {}, areas: { ar: { id: 'ar', title: '', rect } }, notes: { n: { id: 'n', text: '\nUse pnpm\nnot npm', rect }, empty: { id: 'empty', text: ' ', rect } } } },
      relations: {
        n: { id: 'n', from: { kind: 'note', id: 'n' }, to: { kind: 'panel', id: 'b' } },
        empty: { id: 'empty', from: { kind: 'note', id: 'empty' }, to: { kind: 'panel', id: 'b' } },
        a: { id: 'a', from: { kind: 'panel', id: 'a' }, to: port },
        through: { id: 'through', from: port, to: { kind: 'panel', id: 'b' } },
      },
    }
    expect(relationFieldsOf(doc, doc.panels.b, true).connected).toEqual([
      { end: { kind: 'note', id: 'n' }, title: 'Use pnpm', direct: true, shared: false },
      { end: { kind: 'panel', id: 'a' }, title: 'a', direct: false, shared: false },
    ])
    expect(relationFieldsOf(doc, doc.panels.a, true).flowsTo).toEqual(['b'])
  })

  it('lists a skill reached twice once, and says which share a line', () => {
    registerPanelDefinitions(PANEL_DEFINITIONS)
    const rect = { origin: { x: 0, y: 0 }, size: { width: 10, height: 10 } }
    const base = docWith(true)
    const b = { kind: 'panel' as const, id: 'b' }
    const doc: WorkspaceDocument = {
      ...base,
      canvases: { c: { ...base.canvases.c, skills: { list: { id: 'list', names: ['pdf', 'docx', 'xlsx'], rect }, one: { id: 'one', names: ['pdf'], rect } } } },
      relations: {
        one: { id: 'one', from: { kind: 'skill', id: 'one' }, to: b },
        list: { id: 'list', from: { kind: 'skill', id: 'list' }, to: b },
      },
    }
    expect(relationFieldsOf(doc, doc.panels.b, true).connected.map(({ title, shared }) => [title, shared])).toEqual([['pdf', false], ['docx', true], ['xlsx', true]])
  })
})
