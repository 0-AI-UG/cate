import { beforeEach, describe, expect, it, vi } from 'vitest'
import { BUILT_IN_BY_ID, DEFAULT_DARK_THEME_ID } from '@kernel/interaction/contract'
import { applyOp, createDocument, MAIN_WINDOW, opChanges, type DocBatch, type DocChange, type WorkspaceDocument } from '@workspace/document/contract'
import { worktreeColor } from '@workspace/repository/contract'

const h = vi.hoisted(() => ({
  doc: null as unknown as WorkspaceDocument,
  send: vi.fn(async (_req: { panelId: string; prompt: string }) => ({})),
}))
vi.mock('@client/document', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@client/document')>()),
  documentStoreFor: () => ({
    getSnapshot: () => h.doc,
    propose: (op: DocChange | DocBatch) => {
      for (const change of opChanges(op)) {
        const result = applyOp(h.doc, change)
        if (result.error) return { ok: false, refused: result.error }
        h.doc = result.doc
      }
      return { ok: true }
    },
  }),
}))
vi.mock('@client/connections', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@client/connections')>()),
  clientIdentity: () => ({ device: { name: 'iPhone' } }),
}))
vi.mock('@kernel/rpc/client', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@kernel/rpc/client')>()),
  workspaceFor: () => ({ agents: { send: h.send } }),
}))

import { registerPanelDefinitions } from '@client/host'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { canvasItemsOf, createCanvasItemHandlers } from './canvasItems'
import { colorHex } from './theme'

registerPanelDefinitions([...PANEL_DEFINITIONS])
const theme = BUILT_IN_BY_ID[DEFAULT_DARK_THEME_ID]
const C = 'c'
const rect = (x: number, y: number, w = 100, hgt = 100) => ({ origin: { x, y }, size: { width: w, height: hgt } })
const api = createCanvasItemHandlers()
const base = { workspaceId: 'ws', canvasId: C }

beforeEach(() => {
  h.send.mockClear()
  h.doc = createDocument()
  const add = (change: DocChange) => {
    const result = applyOp(h.doc, change)
    if (result.error) throw new Error(result.error.message)
    h.doc = result.doc
  }
  add({ kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'cv', canvasId: C, fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } })
  add({ kind: 'addPanel', record: { id: 'agent', type: 'terminal', title: 'agent', fields: {} }, at: { to: 'canvas', canvasId: C, nodeId: 'n1', stackId: 'k1', rect: rect(100, 100) } })
  add({ kind: 'setWorktree', worktree: { id: 'w', path: '/wt', color: 'green', status: 'ready' } })
})

describe('canvas areas and notes for the app', () => {
  it('sends areas largest first in their worktree color, with the panels in them, and notes with whom they go to', () => {
    h.doc = applyOp(h.doc, { kind: 'addArea', canvasId: C, area: { id: 'inner', rect: rect(50, 50, 400, 400), title: 'API', worktreeId: 'w' } }).doc
    h.doc = applyOp(h.doc, { kind: 'addArea', canvasId: C, area: { id: 'outer', rect: rect(0, 0, 2000, 2000), title: 'Feature' } }).doc
    h.doc = applyOp(h.doc, { kind: 'addNote', canvasId: C, note: { id: 'n', rect: rect(200, 300), text: 'use pnpm', author: 'Anna' } }).doc
    const { areas, notes } = canvasItemsOf(h.doc, h.doc.canvases[C], theme)
    expect(areas.map((a) => a.id)).toEqual(['outer', 'inner'])
    expect(areas[1]).toEqual({
      id: 'inner', title: 'API', rect: { x: 50, y: 50, width: 400, height: 400 },
      color: colorHex(worktreeColor('green', theme)!), worktreeId: 'w', panels: ['agent'],
      holds: { nodes: ['n1'], notes: ['n'], skills: [], areas: [] },
    })
    expect(areas[0]).toMatchObject({ color: null, worktreeId: null, panels: ['agent'], holds: { nodes: ['n1'], notes: ['n'], skills: [], areas: ['inner'] } })
    expect(notes).toEqual([{
      id: 'n', text: 'use pnpm', rect: { x: 200, y: 300, width: 100, height: 100 },
      author: 'Anna', sendTo: ['agent'],
    }])
  })

  it('adds, edits, moves and removes notes', async () => {
    const spot = { rect: { x: 0, y: 0, width: 240, height: 160 } }
    const id = (await api['canvas.addNote']({ workspaceId: 'ws', placement: { canvasPanelId: 'cv', spot }, text: 'hi' }))!
    expect(h.doc.canvases[C].notes[id]).toMatchObject({ text: 'hi', author: 'iPhone', rect: { origin: { x: 0, y: 0 } } })
    expect(await api['canvas.updateNote']({ ...base, noteId: id, text: 'bye', origin: { x: 500, y: 20 } })).toBe(true)
    expect(h.doc.canvases[C].notes[id]).toMatchObject({ text: 'bye', rect: { origin: { x: 500, y: 20 } } })
    expect(await api['canvas.sendNote']({ ...base, noteId: id, panelId: 'agent' })).toBe(true)
    expect(h.send).toHaveBeenCalledWith({ panelId: 'agent', prompt: 'bye' })
    expect(await api['canvas.removeNote']({ ...base, noteId: id })).toBe(true)
    expect(await api['canvas.updateNote']({ ...base, noteId: id, text: 'x' })).toBe(false)
  })

  it('sends, moves and removes skills', async () => {
    h.doc = applyOp(h.doc, { kind: 'addArea', canvasId: C, area: { id: 'a', rect: rect(0, 0, 900, 900), title: 'API' } }).doc
    h.doc = applyOp(h.doc, { kind: 'addSkill', canvasId: C, skill: { id: 's', names: ['pdf'], rect: rect(20, 20, 240, 40) } }).doc
    const { areas, skills } = canvasItemsOf(h.doc, h.doc.canvases[C], theme)
    expect(areas[0].holds.skills).toEqual(['s'])
    expect(skills).toEqual([{ id: 's', names: ['pdf'], rect: { x: 20, y: 20, width: 240, height: 40 } }])
    expect(await api['canvas.updateSkill']({ ...base, skillId: 's', origin: { x: 60, y: 80 } })).toBe(true)
    expect(h.doc.canvases[C].skills.s).toEqual({ id: 's', names: ['pdf'], rect: rect(60, 80, 240, 40) })
    expect(await api['canvas.removeSkill']({ ...base, skillId: 's' })).toBe(true)
    expect(await api['canvas.updateSkill']({ ...base, skillId: 's', origin: { x: 0, y: 0 } })).toBe(false)
  })

  it('adds areas at the picked spot, binds, moves with contents and removes them', async () => {
    const spot = { rect: { x: 60, y: 60, width: 180, height: 180 } }
    const id = (await api['canvas.addArea']({ workspaceId: 'ws', placement: { canvasPanelId: 'cv', spot } }))!
    expect(h.doc.canvases[C].areas[id].rect).toEqual(rect(60, 60, 180, 180))
    expect(await api['canvas.updateArea']({ ...base, areaId: id, title: 'API', worktreeId: 'w' })).toBe(true)
    expect(h.doc.canvases[C].areas[id]).toMatchObject({ title: 'API', worktreeId: 'w' })
    expect(await api['canvas.moveArea']({ ...base, areaId: id, origin: { x: 160, y: 60 } })).toBe(true)
    expect(await api['canvas.updateArea']({ ...base, areaId: id, rect: { x: 120, y: 60, width: 300, height: 240 } })).toBe(true)
    expect(h.doc.canvases[C].areas[id]).toMatchObject({ title: 'API', rect: rect(120, 60, 300, 240) })
    expect(h.doc.canvases[C].nodes.n1.rect.origin).toEqual({ x: 200, y: 100 })
    expect(await api['canvas.removeArea']({ ...base, areaId: id, contents: false })).toBe(true)
    expect(h.doc.canvases[C].nodes.n1).toBeDefined()
    expect(await api['canvas.moveArea']({ ...base, areaId: id, origin: { x: 0, y: 0 } })).toBe(false)
  })
})
