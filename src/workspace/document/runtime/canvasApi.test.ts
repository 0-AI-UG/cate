import { describe, expect, it } from 'vitest'
import { rect } from '@workspace/canvas/contract'
import { applyOp, createDocument, MAIN_WINDOW, type DocChange, type WorkspaceDocument } from '../contract'
import { createDocumentApiHandlers, type NoteListRow } from './api'
import type { DocumentService } from './documentService'

const C = 'canvas-cv'

function world() {
  let doc: WorkspaceDocument = createDocument()
  const apply = (change: DocChange) => {
    const result = applyOp(doc, change)
    if (result.error) throw new Error(result.error.message)
    doc = result.doc
  }
  apply({ kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'cv', canvasId: C, fields: {} }, at: { to: 'stack', dock: { windowId: MAIN_WINDOW }, stackId: 's1' } })
  apply({ kind: 'addPanel', record: { id: 'agent', type: 'terminal', title: 'Claude', fields: {} }, at: { to: 'canvas', canvasId: C, nodeId: 'n1', stackId: 'k1', rect: rect(100, 100, 400, 300) } })
  apply({ kind: 'addPanel', record: { id: 'other', type: 'terminal', title: 'Other', fields: {} }, at: { to: 'canvas', canvasId: C, nodeId: 'n2', stackId: 'k2', rect: rect(5000, 100, 400, 300) } })
  apply({ kind: 'addArea', canvasId: C, area: { id: 'outer', rect: rect(0, 0, 2000, 1000), title: 'Feature' } })
  apply({ kind: 'addArea', canvasId: C, area: { id: 'inner', rect: rect(50, 50, 800, 600), title: 'API' } })
  apply({ kind: 'addNote', canvasId: C, note: { id: 'note-outer', rect: rect(1500, 500, 100, 100), text: 'Ship by Friday' } })
  apply({ kind: 'addNote', canvasId: C, note: { id: 'note-far', rect: rect(9000, 500, 100, 100), text: 'Unrelated' } })
  const document = { get: () => doc, apply } as unknown as DocumentService
  const handlers = createDocumentApiHandlers({
    document,
    presence: { activePanelId: () => undefined },
    checkRemoval: () => {},
    createPanel: () => null,
  })
  const ctx = (panelId?: string) => ({ caller: { kind: 'cli' as const, id: 'c', panelId }, method: '', signal: new AbortController().signal, sticky: { get: () => undefined, set: () => {}, clear: () => {} } })
  return { handlers: handlers.canvas, ctx, doc: () => doc }
}

describe('cate canvas note and area', () => {
  it("adds a note beside the caller, written by the caller's panel", async () => {
    const w = world()
    const { noteId } = await w.handlers['note.add']({ text: 'Use pnpm' }, w.ctx('agent')) as { noteId: string }
    const note = w.doc().canvases[C].notes[noteId]
    expect(note).toMatchObject({ text: 'Use pnpm', author: 'Claude' })
    const node = w.doc().canvases[C].nodes.n1.rect
    expect(note.rect.origin.x >= node.origin.x + node.size.width || note.rect.origin.y >= node.origin.y + node.size.height
      || note.rect.origin.x + note.rect.size.width <= node.origin.x || note.rect.origin.y + note.rect.size.height <= node.origin.y).toBe(true)
  })

  it("lists the notes the caller's agent is given, or all", async () => {
    const w = world()
    const { noteId } = await w.handlers['note.add']({ text: 'here' }, w.ctx('agent')) as { noteId: string }
    const mine = await w.handlers['note.list']({ all: false }, w.ctx('agent')) as NoteListRow[]
    expect(mine.map((n) => n.noteId).sort()).toEqual([noteId, 'note-outer'].sort())
    const all = await w.handlers['note.list']({ all: true }, w.ctx('agent')) as NoteListRow[]
    expect(all).toHaveLength(3)
    expect(await w.handlers['note.list']({ all: false }, w.ctx('other'))).toEqual([])
  })

  it('edits and removes a note by unique prefix', async () => {
    const w = world()
    await w.handlers['note.edit']({ noteId: 'note-o', text: 'Ship by Monday' }, w.ctx('agent'))
    expect(w.doc().canvases[C].notes['note-outer'].text).toBe('Ship by Monday')
    await expect(Promise.resolve().then(() => w.handlers['note.remove']({ noteId: 'note-' }, w.ctx('agent')))).rejects.toMatchObject({ code: 'rejected' })
    await w.handlers['note.remove']({ noteId: 'note-far' }, w.ctx('agent'))
    expect(w.doc().canvases[C].notes['note-far']).toBeUndefined()
  })

  it("lists areas and marks the caller's", async () => {
    const w = world()
    const rows = await w.handlers['area.list']({}, w.ctx('agent'))
    expect(rows).toEqual([
      { areaId: 'outer', title: 'Feature', here: false },
      { areaId: 'inner', title: 'API', here: true },
    ])
  })
})
