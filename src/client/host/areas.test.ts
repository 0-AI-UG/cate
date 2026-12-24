import { beforeEach, describe, expect, it, vi } from 'vitest'
import { applyOp, createDocument, MAIN_WINDOW, NOTE_SIZE, opChanges, type DocBatch, type DocChange, type WorkspaceDocument } from '@workspace/document/contract'

const h = vi.hoisted(() => ({
  doc: null as unknown as WorkspaceDocument,
  proposed: [] as Array<DocChange | DocBatch>,
  send: vi.fn(async (_req: { panelId: string; prompt: string }) => ({})),
}))
vi.mock('@client/document', () => ({
  documentStoreFor: () => ({
    getSnapshot: () => h.doc,
    propose: (op: DocChange | DocBatch) => {
      h.proposed.push(op)
      for (const change of opChanges(op)) {
        const result = applyOp(h.doc, change)
        if (result.error) return { ok: false, refused: result.error }
        h.doc = result.doc
      }
      return { ok: true, opId: { clientId: 'c', counter: h.proposed.length } }
    },
    pending: [],
    subscribe: () => () => {},
    onRefused: () => () => {},
  }),
}))
vi.mock('@client/connections', () => ({ clientIdentity: () => ({ device: { name: 'Anna’s Mac' } }) }))
vi.mock('@kernel/rpc/client', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@kernel/rpc/client')>()),
  runtimeFor: () => ({ agents: { send: h.send } }),
}))

import { installMockClientUi } from '../../test/clientUi'
import { fakeWork } from '../../test/clientWorkspace'
import { askRemoveArea, createArea, createNote, mergeSkills, moveArea, notePanels, placeSkill, removeArea, removeFromCanvas, removeNote, removeSkill, sendNoteToAgent, updateArea, updateNote, updateSkill } from './areas'

const C = 'c'
const rect = (x: number, y: number, w = 100, h = 100) => ({ origin: { x, y }, size: { width: w, height: h } })

beforeEach(() => {
  h.proposed = []
  h.send.mockClear()
  h.doc = createDocument()
  const add = (change: DocChange) => { h.doc = applyOp(h.doc, change).doc }
  add({ kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'cv', canvasId: C, fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } })
  add({ kind: 'addPanel', record: { id: 'in', type: 'terminal', title: 'in', fields: {} }, at: { to: 'canvas', canvasId: C, nodeId: 'n1', stackId: 'k1', rect: rect(100, 100) } })
  add({ kind: 'addPanel', record: { id: 'out', type: 'terminal', title: 'out', fields: {} }, at: { to: 'canvas', canvasId: C, nodeId: 'n2', stackId: 'k2', rect: rect(3000, 100) } })
})

it('creates an area at a point, or around nodes', () => {
  const at = createArea('ws', C, { x: 0, y: 0 })!
  expect(h.doc.canvases[C].areas[at]).toMatchObject({ title: 'New area', rect: { origin: { x: 0, y: 0 } } })
  const around = createArea('ws', C, { x: 0, y: 0 }, ['n1', 'gone'])!
  expect(h.doc.canvases[C].areas[around].rect).toEqual(rect(60, 60, 180, 180))
})

it("creates a note signed by this device's person", () => {
  const id = createNote('ws', C, { x: 0, y: 0 }, 'hi')!
  expect(h.doc.canvases[C].notes[id]).toEqual({ id, rect: { origin: { x: 0, y: 0 }, size: NOTE_SIZE }, text: 'hi', author: 'Anna’s Mac' })
  expect(createNote('ws', 'no-canvas', { x: 0, y: 0 })).toBeNull()
})

it('updates and removes areas and notes', async () => {
  const area = createArea('ws', C, { x: 0, y: 0 })!
  const note = createNote('ws', C, { x: 0, y: 0 })!
  expect(updateArea('ws', C, area, { title: 'API', color: 'blue' })).toBe(true)
  expect(updateNote('ws', C, note, { text: 'use pnpm' })).toBe(true)
  expect(h.doc.canvases[C].areas[area]).toMatchObject({ title: 'API', color: 'blue' })
  expect(h.doc.canvases[C].notes[note].text).toBe('use pnpm')
  expect(await removeArea('ws', C, area, { contents: false })).toBe(true)
  expect(removeNote('ws', C, note)).toBe(true)
  expect(removeNote('ws', C, note)).toBe(false)
})

it('moves an area with what it holds as one batch, leaving locked nodes', () => {
  const area = createArea('ws', C, { x: 0, y: 0 })!
  const note = createNote('ws', C, { x: 400, y: 400 })!
  h.proposed = []
  expect(moveArea('ws', C, area, { x: 40, y: 0 })).toBe(true)
  expect(h.proposed).toHaveLength(1)
  expect(h.proposed[0]).toMatchObject({ kind: 'batch' })
  expect(h.doc.canvases[C].nodes.n1.rect.origin).toEqual({ x: 140, y: 100 })
  expect(h.doc.canvases[C].notes[note].rect.origin).toEqual({ x: 440, y: 400 })
  moveArea('ws', C, area, { x: 40, y: 0 }, (nodeId) => nodeId !== 'n1')
  expect(h.doc.canvases[C].nodes.n1.rect.origin).toEqual({ x: 140, y: 100 })
  expect(h.doc.canvases[C].areas[area].rect.origin).toEqual({ x: 80, y: 0 })
  expect(moveArea('ws', C, 'gone', { x: 1, y: 1 })).toBe(false)
})

it("offers a note to its area's panels, else the canvas's, and sends its text", async () => {
  const loose = createNote('ws', C, { x: 5000, y: 5000 }, '  ship it  ')!
  expect(notePanels('ws', C, loose).sort()).toEqual(['in', 'out'])
  createArea('ws', C, { x: 0, y: 0 })
  const inside = createNote('ws', C, { x: 300, y: 300 })!
  expect(notePanels('ws', C, inside)).toEqual(['in'])
  expect(await sendNoteToAgent('ws', C, loose, 'in')).toBe(true)
  expect(h.send).toHaveBeenCalledWith({ panelId: 'in', prompt: 'ship it' })
  expect(await sendNoteToAgent('ws', C, inside, 'in')).toBe(false)
})

it('creates a skill with its line as one batch, recolors and removes it with the line', () => {
  expect(placeSkill('ws', C, 'pdf', { point: { x: 0, y: 0 }, to: { kind: 'panel', id: 'in' } })).toBe(true)
  const [id] = Object.keys(h.doc.canvases[C].skills)
  expect(h.proposed).toHaveLength(1)
  expect(h.doc.canvases[C].skills[id]).toMatchObject({ id, names: ['pdf'] })
  expect(Object.values(h.doc.relations)).toMatchObject([{ from: { kind: 'skill', id }, to: { kind: 'panel', id: 'in' } }])
  expect(updateSkill('ws', C, id, { color: 'blue' })).toBe(true)
  expect(h.doc.canvases[C].skills[id].color).toBe('blue')
  expect(removeSkill('ws', C, id)).toBe(true)
  expect(h.doc.relations).toEqual({})
  expect(placeSkill('ws', 'no-canvas', 'pdf', { point: { x: 0, y: 0 } })).toBe(false)
})

it('joins skills into a list, takes one out to a place or another item, each as one step', () => {
  for (const [name, x] of [['pdf', 0], ['docx', 400], ['xlsx', 800]] as const) placeSkill('ws', C, name, { point: { x, y: 0 } })
  const items = () => Object.values(h.doc.canvases[C].skills)
  const [pdf, docx, xlsx] = items().map(({ id }) => id)
  h.proposed = []
  expect(mergeSkills('ws', docx, pdf)).toBe(true)
  expect(placeSkill('ws', C, 'docx', { into: xlsx }, pdf)).toBe(true)
  expect(items().map(({ names }) => names)).toEqual([['pdf'], ['xlsx', 'docx']])
  expect(placeSkill('ws', C, 'docx', { point: { x: 100, y: 500 } }, xlsx)).toBe(true)
  expect(items()).toMatchObject([{ names: ['pdf'] }, { names: ['xlsx'] }, { names: ['docx'], rect: { origin: { x: 100, y: 500 } } }])
  expect(h.proposed).toHaveLength(3)
  // Back on the list it came from: nothing to do.
  expect(placeSkill('ws', C, 'pdf', { into: pdf }, pdf)).toBe(true)
  expect(h.proposed).toHaveLength(3)
  mergeSkills('ws', docx, pdf)
  mergeSkills('ws', xlsx, pdf)
  expect(removeSkill('ws', C, pdf, 'pdf')).toBe(true)
  expect(h.doc.canvases[C].skills[pdf].names).toEqual(['xlsx'])
})

describe('deleting an area', () => {
  /** An area holding the panel `in`, a note and an area with a skill in it. */
  function full() {
    const area = createArea('ws', C, { x: 0, y: 0 })!
    const inner = createArea('ws', C, { x: 400, y: 400 })!
    h.doc = applyOp(h.doc, { kind: 'updateArea', canvasId: C, id: inner, patch: { rect: rect(400, 400, 400, 300) } }).doc
    createNote('ws', C, { x: 20, y: 400 })
    placeSkill('ws', C, 'pdf', { point: { x: 440, y: 440 }, to: { kind: 'panel', id: 'in' } })
    const outside = createNote('ws', C, { x: 5000, y: 0 })!
    h.proposed = []
    return { area, inner, outside }
  }

  it('asks what goes with it, and leaves what it holds when told to', async () => {
    const { area, inner } = full()
    const confirmRemoveArea = vi.fn().mockResolvedValueOnce('cancel').mockResolvedValue('area')
    installMockClientUi({ confirmRemoveArea })
    expect(await askRemoveArea('ws', C, area)).toBe(false)
    expect(confirmRemoveArea).toHaveBeenCalledWith({ title: 'New area', panels: 1, items: 3 })
    expect(h.proposed).toEqual([])
    expect(await askRemoveArea('ws', C, area)).toBe(true)
    expect(Object.keys(h.doc.canvases[C].areas)).toEqual([inner])
    expect(h.doc.panels.in).toBeDefined()
  })

  it('deletes an empty one without asking', async () => {
    const area = createArea('ws', C, { x: 8000, y: 0 })!
    const confirmRemoveArea = vi.fn()
    installMockClientUi({ confirmRemoveArea })
    expect(await askRemoveArea('ws', C, area)).toBe(true)
    expect(confirmRemoveArea).not.toHaveBeenCalled()
  })

  it('takes everything in it as one op, once every panel agreed', async () => {
    const { area, outside } = full()
    const work = fakeWork(['in'], 'cancel')
    installMockClientUi({ confirmRemoveArea: vi.fn().mockResolvedValue('contents') })
    // A running agent that should stay keeps the area and the rest with it.
    expect(await askRemoveArea('ws', C, area)).toBe(false)
    expect(h.proposed).toEqual([])
    work.ask = async () => 'discard'
    expect(await askRemoveArea('ws', C, area)).toBe(true)
    expect(h.proposed).toHaveLength(1)
    const canvas = h.doc.canvases[C]
    expect([Object.keys(canvas.nodes), canvas.areas, Object.keys(canvas.notes), canvas.skills, h.doc.relations]).toEqual([['n2'], {}, [outside], {}, {}])
    work.stop()
  })
})

it('takes a selection of panels and items off as one undo step, and nothing when a panel says no', async () => {
  const area = createArea('ws', C, { x: 0, y: 0 })!
  const held = createNote('ws', C, { x: 400, y: 400 })!
  const note = createNote('ws', C, { x: 5000, y: 5000 })!
  const confirmRemoveArea = vi.fn()
  installMockClientUi({ confirmRemoveArea })
  const things = { nodes: ['n1'], items: [{ kind: 'area', id: area }, { kind: 'note', id: note }] as const }
  const work = fakeWork(Object.keys(h.doc.panels), 'cancel')
  try {
    h.proposed = []
    expect(await removeFromCanvas('ws', C, things)).toBe(false)
    expect(h.proposed).toEqual([])
    work.ask = async () => 'discard'
    expect(await removeFromCanvas('ws', C, things)).toBe(true)
    expect(h.proposed).toHaveLength(1)
    const { nodes, areas, notes } = h.doc.canvases[C]
    expect(nodes.n1).toBeUndefined()
    expect(areas).toEqual({})
    // What was not selected stays, also when its area goes.
    expect(Object.keys(notes)).toEqual([held])
    expect(confirmRemoveArea).not.toHaveBeenCalled()
  } finally { work.stop() }
})
