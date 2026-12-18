import { beforeEach, expect, it, vi } from 'vitest'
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
      return { ok: true }
    },
  }),
}))
vi.mock('@client/connections', () => ({ clientIdentity: () => ({ device: { name: 'Anna’s Mac' } }) }))
vi.mock('@kernel/rpc/client', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@kernel/rpc/client')>()),
  runtimeFor: () => ({ agents: { send: h.send } }),
}))

import { createArea, createNote, createSkill, moveArea, notePanels, removeArea, removeNote, removeSkill, sendNoteToAgent, updateArea, updateNote, updateSkill } from './areas'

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

it('updates and removes areas and notes', () => {
  const area = createArea('ws', C, { x: 0, y: 0 })!
  const note = createNote('ws', C, { x: 0, y: 0 })!
  expect(updateArea('ws', C, area, { title: 'API', color: 'blue' })).toBe(true)
  expect(updateNote('ws', C, note, { text: 'use pnpm' })).toBe(true)
  expect(h.doc.canvases[C].areas[area]).toMatchObject({ title: 'API', color: 'blue' })
  expect(h.doc.canvases[C].notes[note].text).toBe('use pnpm')
  expect(removeArea('ws', C, area) && removeNote('ws', C, note)).toBe(true)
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
  const id = createSkill('ws', C, { x: 0, y: 0 }, 'pdf', { kind: 'panel', id: 'in' })!
  expect(h.proposed).toHaveLength(1)
  expect(h.doc.canvases[C].skills[id]).toMatchObject({ id, name: 'pdf' })
  expect(Object.values(h.doc.relations)).toMatchObject([{ from: { kind: 'skill', id }, to: { kind: 'panel', id: 'in' } }])
  expect(updateSkill('ws', C, id, { color: 'blue' })).toBe(true)
  expect(h.doc.canvases[C].skills[id].color).toBe('blue')
  expect(removeSkill('ws', C, id)).toBe(true)
  expect(h.doc.relations).toEqual({})
  expect(createSkill('ws', 'no-canvas', { x: 0, y: 0 }, 'pdf')).toBeNull()
})
