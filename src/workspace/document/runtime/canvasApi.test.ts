import { describe, expect, it } from 'vitest'
import { rect } from '@workspace/canvas/contract'
import { applyOp, createDocument, MAIN_WINDOW, type DocChange, type WorkspaceDocument } from '../contract'
import { createDocumentApiHandlers, type CanvasSkillListRow, type NoteListRow } from './api'
import type { DocumentService } from './documentService'

const C = 'canvas-cv'

function world() {
  let doc: WorkspaceDocument = createDocument()
  const apply = (change: DocChange) => {
    const result = applyOp(doc, change)
    if (result.error) throw new Error(result.error.message)
    doc = result.doc
  }
  apply({ kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'cv', canvasId: C, fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } })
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
    skillNames: () => ['pdf'],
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

  it('lists the notes on the canvas', async () => {
    const w = world()
    const { noteId } = await w.handlers['note.add']({ text: 'here' }, w.ctx('agent')) as { noteId: string }
    const notes = await w.handlers['note.list']({}, w.ctx('agent')) as NoteListRow[]
    expect(notes).toHaveLength(3)
    expect(notes).toContainEqual(expect.objectContaining({ noteId, text: 'here', author: 'Claude' }))
    // The area is the smallest one holding the note; none outside them all.
    expect(notes.find((row) => row.noteId === 'note-outer')?.area).toBe('Feature')
    expect(notes.find((row) => row.noteId === 'note-far')).not.toHaveProperty('area')
  })

  it('edits and removes a note by unique prefix', async () => {
    const w = world()
    await w.handlers['note.edit']({ noteId: 'note-o', text: 'Ship by Monday' }, w.ctx('agent'))
    expect(w.doc().canvases[C].notes['note-outer'].text).toBe('Ship by Monday')
    await expect(Promise.resolve().then(() => w.handlers['note.remove']({ noteId: 'note-' }, w.ctx('agent')))).rejects.toMatchObject({ code: 'rejected' })
    await w.handlers['note.remove']({ noteId: 'note-far' }, w.ctx('agent'))
    expect(w.doc().canvases[C].notes['note-far']).toBeUndefined()
  })

  it('adds a skill of the workspace beside the caller, lists and removes it', async () => {
    const w = world()
    const { skillId } = await w.handlers['skill.add']({ name: 'pdf' }, w.ctx('agent')) as { skillId: string }
    expect(w.doc().canvases[C].skills[skillId]).toMatchObject({ names: ['pdf'] })
    expect(await w.handlers['skill.list']({}, w.ctx('agent')) as CanvasSkillListRow[]).toMatchObject([{ skillId, names: ['pdf'] }])
    await expect(Promise.resolve().then(() => w.handlers['skill.add']({ name: 'nope' }, w.ctx('agent')))).rejects.toThrow('no skill named nope in this workspace; it has pdf')
    await w.handlers['skill.remove']({ skillId: skillId.slice(0, 8) }, w.ctx('agent'))
    expect(w.doc().canvases[C].skills).toEqual({})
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
