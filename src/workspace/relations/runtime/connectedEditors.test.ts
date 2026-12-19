import { promises as fs } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { isRpcError } from '@kernel/rpc/contract'
import { MAIN_WINDOW, type DocChange, type PanelType } from '@workspace/document/contract'
import { createDocumentService, type DocumentService } from '@workspace/document/runtime'
import { panelDefinition } from '@panels/definitions'
import { RELATION_CONTEXT_MODE_FIELD } from '../contract'
import { createConnectedEditors, type SharedEditor } from './index'

const relationRole = (type: string) => panelDefinition(type)?.relation

let dir: string
let document: DocumentService
beforeEach(async () => {
  dir = await fs.mkdtemp(path.join(os.tmpdir(), 'cate-relations-'))
  document = createDocumentService({ file: path.join(dir, 'document.json'), debounceMs: 60_000 })
})
afterEach(async () => {
  document.dispose()
  await fs.rm(dir, { recursive: true, force: true })
})

const add = (id: string, type: PanelType, fields: Record<string, string> = {}): DocChange => ({
  kind: 'addPanel',
  record: { id, type, title: id, fields },
  at: { to: 'window', windowId: MAIN_WINDOW },
})
const relate = (id: string, from: string, to: string): DocChange =>
  ({ kind: 'addRelation', relation: { id, from: { kind: 'panel', id: from }, to: { kind: 'panel', id: to } } })
const flushMicrotasks = () => new Promise<void>((r) => setTimeout(r, 0))

function fakeEditor(ok = true) {
  const calls: boolean[] = []
  let flushes = 0
  const editor: SharedEditor = {
    setShared: (shared) => { calls.push(shared) },
    flushShared: async () => { flushes++; return ok },
  }
  return { editor, calls, flushes: () => flushes }
}

describe('connected editors', () => {
  it('shares editors that flow to a terminal and stops when disconnected', async () => {
    const e1 = fakeEditor()
    const img = fakeEditor()
    let enabled = true
    const service = createConnectedEditors({
      document,
      enabled: () => enabled,
      editor: (id) => (id === 'ed' ? e1.editor : id === 'img' ? img.editor : undefined),
      relationRole,
    })
    document.apply(add('term', 'terminal'))
    document.apply(add('ed', 'editor'))
    document.apply(add('img', 'editor', { filePath: '/repo/a.png' }))
    document.apply(relate('r1', 'ed', 'term'))
    document.apply(relate('r2', 'img', 'term'))
    await flushMicrotasks()
    expect(e1.calls).toEqual([true])
    expect(img.calls).toEqual([])
    expect(service.connected('term').map((r) => r.id)).toEqual(['ed'])

    document.apply({ kind: 'removeRelation', id: 'r1' })
    await flushMicrotasks()
    expect(e1.calls).toEqual([true, false])

    document.apply(relate('r3', 'ed', 'term'))
    await flushMicrotasks()
    enabled = false
    service.reconcile()
    expect(e1.calls).toEqual([true, false, true, false])
    service.dispose()
  })

  it('shares an editor that reaches a terminal through an area, not one that reaches another terminal', async () => {
    const editors = { through: fakeEditor(), other: fakeEditor(), loose: fakeEditor() }
    const service = createConnectedEditors({
      document,
      enabled: () => true,
      editor: (id) => editors[id as keyof typeof editors]?.editor,
      relationRole,
    })
    for (const id of ['term', 'next']) document.apply(add(id, 'terminal'))
    for (const id of Object.keys(editors)) document.apply(add(id, 'editor'))
    document.apply({ kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: '', canvasId: 'c', fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } })
    document.apply({ kind: 'addArea', canvasId: 'c', area: { id: 'area', title: '', rect: { origin: { x: 0, y: 0 }, size: { width: 9, height: 9 } } } })
    const port = { kind: 'area' as const, id: 'area', port: 'in' as const }
    document.apply({ kind: 'addRelation', relation: { id: 'r1', from: { kind: 'panel', id: 'through' }, to: port } })
    document.apply({ kind: 'addRelation', relation: { id: 'r2', from: port, to: { kind: 'panel', id: 'term' } } })
    document.apply(relate('r3', 'other', 'next'))
    document.apply(relate('r4', 'next', 'term'))
    await flushMicrotasks()
    expect(service.connected('term').map((r) => r.id)).toEqual(['through'])
    expect(service.connected('next').map((r) => r.id)).toEqual(['other'])
    expect(editors.through.calls).toEqual([true])
    expect(editors.loose.calls).toEqual([])
    service.dispose()
  })

  it('shares whatever the context delivery of the terminal, and flushes nothing while connections are off', async () => {
    const editor = fakeEditor(false)
    let enabled = true
    const service = createConnectedEditors({ document, enabled: () => enabled, editor: () => editor.editor, relationRole })
    document.apply(add('term', 'terminal', { [RELATION_CONTEXT_MODE_FIELD]: 'off' }))
    document.apply(add('ed', 'editor'))
    document.apply(relate('r1', 'ed', 'term'))
    await flushMicrotasks()
    expect(editor.calls).toEqual([true])
    enabled = false
    await service.flush('term')
    expect(editor.flushes()).toBe(0)
    service.dispose()
  })

  it('flushes before a prompt and blocks on a failed sync', async () => {
    const good = fakeEditor(true)
    const bad = fakeEditor(false)
    const editors: Record<string, SharedEditor> = { a: good.editor, b: bad.editor }
    const service = createConnectedEditors({ document, enabled: () => true, editor: (id) => editors[id], relationRole })
    document.apply(add('agent', 'terminal'))
    document.apply(add('a', 'editor'))
    document.apply(relate('r1', 'a', 'agent'))
    await service.flush('agent')
    expect(good.flushes()).toBe(1)

    document.apply(add('b', 'editor'))
    document.apply(relate('r2', 'b', 'agent'))
    const err = await service.flush('agent').catch((e) => e)
    expect(isRpcError(err, 'conflict')).toBe(true)
    service.dispose()
  })
})
