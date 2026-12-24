// Closing panels against the real runtime: real programs in terminals, real
// unsaved edits, the shells' own questions with a person's answers scripted.

import fs from 'node:fs'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { attachSessions, closeLosses, closePanel, closePanels, registerPanelClose, type CloseAnswer } from '@client/host'
import type { EditorSnapshot } from '@panels/editor/contract'
import type { TerminalSnapshot } from '@panels/terminal/contract'
import { terminalWork } from '@panels/terminal/client'
import { canvasOf } from '@workspace/document/contract'
import { desktopEditorWork } from '../../shells/desktop/ui/panels/editor/close'
import { canvasHolds, type CanvasCloseChoice } from '../../shells/desktop/ui/panels/canvas/close'
import { installMockClientUi } from '../clientUi'
import { startSharedWorkspace, until, type SharedWorkspace, type TestBuffer } from '../sharedWorkspace'

let ws: SharedWorkspace
let file: string
let stops: Array<() => void> = []

beforeEach(async () => {
  ws = await startSharedWorkspace({ files: { 'notes.md': 'base\n' } })
  file = path.join(ws.root, 'notes.md')
  const clients = [ws.a, ws.b]
  stops = [
    attachSessions({ get: (id) => clients.find((client) => client.workspaceId === id)?.connection, subscribe: () => () => {} }),
    registerPanelClose('terminal', { work: terminalWork }),
    registerPanelClose('editor', { work: desktopEditorWork }),
    registerPanelClose('canvas', { holds: canvasHolds }),
  ]
})
afterEach(async () => {
  for (const stop of stops.splice(0)) stop()
  await ws?.stop()
})

/** The person's answers; each is changed as a test goes. */
function person() {
  return installMockClientUi({
    confirm: vi.fn(async () => true),
    confirmCloseWork: vi.fn(async (): Promise<CloseAnswer> => 'cancel'),
    confirmCloseCanvas: vi.fn(async (): Promise<CanvasCloseChoice> => 'cancel'),
    confirmCloseTerminal: vi.fn(async (): Promise<'close' | 'cancel'> => 'cancel'),
  })
}

const panels = (client: 'a' | 'b' = 'a') => ws[client].document.getSnapshot().panels
const settled = () => until(() => (ws.a.document.pending.length === 0 ? true : undefined), 10_000, 'the runtime to answer')

/** A terminal with a program running in it, which the runtime knows. */
async function busyTerminal(options: Record<string, unknown> = {}): Promise<{ id: string; ptyId: string }> {
  const id = ws.a.createPanel('terminal', options)
  const session = ws.a.session<TerminalSnapshot>(id)
  await session.until((s) => s.status === 'running')
  await ws.a.connection.runtime.api.call({ method: 'cate.terminal.type', args: { panelId: id, text: 'sleep 300\r' } })
  const { ptyId } = await session.until((s) => s.activity.type === 'running')
  return { id, ptyId: ptyId! }
}

async function dirtyEditor(options: Record<string, unknown> = {}): Promise<{ id: string; buffer: TestBuffer }> {
  const id = ws.a.createPanel('editor', { filePath: file, ...options })
  await ws.a.session<EditorSnapshot>(id).until((s) => !s.loading)
  const buffer = ws.a.buffer(file)
  await buffer.attached.ready
  await edit(id, buffer)
  return { id, buffer }
}

async function edit(id: string, buffer: TestBuffer): Promise<void> {
  buffer.text.insert(buffer.text.length, 'unsaved')
  await ws.a.session<EditorSnapshot>(id).until((s) => s.dirty)
}

const alive = (ptyId: string) => ws.daemon.workspace.terminal.list().some((t) => t.id === ptyId && t.alive)

describe.skipIf(process.platform === 'win32')('closing panels, against the real runtime', () => {
  it('a canvas asks once about all the work on it; cancel ends nothing, saving writes the file and ends the program', async () => {
    const ui = person()
    const canvas = ws.a.createPanel('canvas')
    const [terminal, editor] = [await busyTerminal({ near: canvas }), await dirtyEditor({ near: canvas })]
    expect(canvasOf(ws.a.document.getSnapshot(), editor.id)).toBe(panels()[canvas].canvasId)

    expect(await closePanel(ws.a.workspaceId, canvas)).toBe(false)
    expect(ui.confirmCloseWork.mock.calls).toEqual([[{
      message: 'Close this canvas and its 2 panels?', detail: 'Open work: 1 running program and 1 editor with unsaved edits.', canSave: true,
    }]])
    expect(alive(terminal.ptyId)).toBe(true)
    expect(fs.readFileSync(file, 'utf8')).toBe('base\n')

    ui.confirmCloseWork.mockResolvedValue('save')
    expect(await closePanel(ws.a.workspaceId, canvas)).toBe(true)
    await until(() => (Object.keys(panels('b')).length === 0 ? true : undefined), 10_000, 'B to see them gone')
    expect(fs.readFileSync(file, 'utf8')).toBe('base\nunsaved')
    await until(() => (alive(terminal.ptyId) ? undefined : true), 10_000, 'the program to end')
    expect(ui.showError).not.toHaveBeenCalled()
  }, 60_000)

  it('panels moved to another canvas keep running through the close, and one undo brings the canvas back', async () => {
    const ui = person()
    const [first, second] = [ws.a.createPanel('canvas'), ws.a.createPanel('canvas')]
    const moving = await busyTerminal({ near: first })
    const other = await busyTerminal({ near: second })
    const [from, to] = [panels()[first].canvasId, panels()[second].canvasId]

    // The terminal closing along stays, so nothing moves either.
    ui.confirmCloseCanvas.mockResolvedValue('move')
    expect(await closePanels(ws.a.workspaceId, [first, other.id])).toBe(false)
    expect(canvasOf(ws.a.document.getSnapshot(), moving.id)).toBe(from)

    expect(await closePanel(ws.a.workspaceId, first)).toBe(true)
    await settled()
    expect(ui.showError).not.toHaveBeenCalled()
    expect(panels()[first]).toBeUndefined()
    expect(canvasOf(ws.a.document.getSnapshot(), moving.id)).toBe(to)
    expect(alive(moving.ptyId)).toBe(true)

    ws.a.document.undo()
    await settled()
    expect(canvasOf(ws.a.document.getSnapshot(), moving.id)).toBe(from)
    expect(alive(moving.ptyId)).toBe(true)
  }, 60_000)

  it('work that starts while the question is open is kept, and the person hears why', async () => {
    const ui = person()
    const editor = await dirtyEditor()
    await ws.a.session(editor.id).send({ kind: 'save' })
    await ws.a.session<EditorSnapshot>(editor.id).until((s) => !s.dirty)
    const terminal = ws.a.createPanel('terminal')
    await ws.a.session<TerminalSnapshot>(terminal).until((s) => s.status === 'running')
    ui.confirm.mockImplementation(async () => { await edit(editor.id, editor.buffer); return true })

    await closePanels(ws.a.workspaceId, [editor.id, terminal])
    await until(() => (ui.showError.mock.calls.length ? true : undefined), 10_000, 'the refusal')
    expect(ui.showError.mock.calls).toEqual([[expect.stringMatching(/^Nothing was closed\. .*unsaved changes/)]])
    expect(Object.keys(panels()).sort()).toEqual([editor.id, terminal].sort())
  }, 60_000)

  it('of two editors on one file, closing one asks nothing and closing both asks', async () => {
    const ui = person()
    const { id } = await dirtyEditor()
    const second = ws.a.createPanel('editor', { filePath: file })
    await ws.a.session<EditorSnapshot>(second).until((s) => s.dirty)
    expect(await closePanels(ws.a.workspaceId, [id, second])).toBe(false)
    expect(ui.confirmCloseWork).toHaveBeenCalledTimes(1)
    expect(await closePanel(ws.a.workspaceId, second)).toBe(true)
    await settled()
    expect(ui.confirmUnsavedChanges).not.toHaveBeenCalled()
    expect(Object.keys(panels())).toEqual([id])
  }, 60_000)

  it('a worktree with a running program goes only once that was agreed to, checkout and all', async () => {
    person()
    const { vcs } = ws.a.connection.runtime
    const worktree = await vcs.worktreeCreate({ branch: 'feature' })
    await until(() => ws.a.document.getSnapshot().worktrees[worktree.id], 10_000, 'the worktree')
    const terminal = await busyTerminal({ worktreeId: worktree.id, cwd: worktree.path })

    await expect(vcs.worktreeRemove({ worktreeId: worktree.id, force: true, discard: [] })).rejects.toMatchObject({ code: 'dirty' })
    expect(fs.existsSync(worktree.path)).toBe(true)
    expect(alive(terminal.ptyId)).toBe(true)

    const losses = await closeLosses(ws.a.workspaceId, [terminal.id])
    expect(losses).toEqual({ count: 1, lost: '1 running program', discard: [terminal.id] })
    await vcs.worktreeRemove({ worktreeId: worktree.id, force: true, discard: losses.discard })
    expect(fs.existsSync(worktree.path)).toBe(false)
    await until(() => (panels()[terminal.id] ? undefined : true), 10_000, 'the panel to go')
  }, 60_000)
})
