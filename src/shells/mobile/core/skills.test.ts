import { beforeEach, describe, expect, it, vi } from 'vitest'
import { applyOp, createDocument, MAIN_WINDOW, opChanges, type DocBatch, type DocChange, type WorkspaceDocument } from '@workspace/document/contract'
import type { WorkspaceSkill, WorkspaceSkills } from '@workspace/skills/contract'

const h = vi.hoisted(() => ({
  doc: null as unknown as WorkspaceDocument,
  state: null as unknown as WorkspaceSkills,
  install: vi.fn(async (_req: { skill: { name: string } }) => {}),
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
vi.mock('@kernel/rpc/client', async (importOriginal) => {
  const runtime = { skills: { rescan: async () => {}, install: h.install, installed: () => null } }
  return {
    ...(await importOriginal<typeof import('@kernel/rpc/client')>()),
    workspaceFor: () => runtime,
    tryWorkspaceFor: () => runtime,
    // The runtime's list comes a moment after it is asked for.
    mirrorChannel: () => ({
      subscribe: (listener: (state: { snapshot: WorkspaceSkills }) => void) => { queueMicrotask(() => listener({ snapshot: h.state })); return () => {} },
      dispose: () => {},
    }),
  }
})

import { registerPanelDefinitions } from '@client/host'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { createSkillHandlers } from './skills'

registerPanelDefinitions([...PANEL_DEFINITIONS])
const C = 'c'
const api = createSkillHandlers()
const skill = (name: string, more: Partial<WorkspaceSkill> = {}): WorkspaceSkill =>
  ({ name, title: name.toUpperCase(), description: `About ${name}`, state: 'installed', path: `/ws/.cate/skills/${name}/SKILL.md`, ...more })
const add = (change: DocChange) => {
  const result = applyOp(h.doc, change)
  if (result.error) throw new Error(result.error.message)
  h.doc = result.doc
}

beforeEach(() => {
  h.install.mockClear()
  h.state = { trusted: true, skills: [skill('pdf'), skill('charts')] }
  h.doc = createDocument()
  add({ kind: 'addPanel', record: { id: 'cv', type: 'canvas', title: 'cv', canvasId: C, fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } })
  add({ kind: 'addPanel', record: { id: 'agent', type: 'terminal', title: 'agent', fields: {} }, at: { to: 'canvas', canvasId: C, nodeId: 'n1', stackId: 'k1', rect: { origin: { x: 100, y: 100 }, size: { width: 600, height: 400 } } } })
  add({ kind: 'addPanel', record: { id: 'docked', type: 'terminal', title: 'docked', fields: {} }, at: { to: 'window', windowId: MAIN_WINDOW } })
})

describe('skills for the app', () => {
  it('lists the workspace\'s skills by title and marks those the agent is given', async () => {
    expect(await api['agents.addSkill']({ workspaceId: 'ws', panelId: 'agent', name: 'pdf' })).toBe(true)
    expect(await api['skills.list']({ workspaceId: 'ws', panelId: 'agent' })).toEqual({
      trusted: true,
      skills: [
        { name: 'charts', title: 'CHARTS', description: 'About charts', given: false },
        { name: 'pdf', title: 'PDF', description: 'About pdf', given: true },
      ],
    })
    expect((await api['skills.list']({ workspaceId: 'ws' }))!.skills.some((s) => s.given)).toBe(false)
  })

  it('gives an agent a skill once, beside it on its canvas', async () => {
    expect(await api['agents.addSkill']({ workspaceId: 'ws', panelId: 'agent', name: 'pdf' })).toBe(true)
    expect(await api['agents.addSkill']({ workspaceId: 'ws', panelId: 'agent', name: 'pdf' })).toBe(true)
    const items = Object.values(h.doc.canvases[C].skills)
    expect(items.map((item) => item.names)).toEqual([['pdf']])
    const { origin, size } = items[0].rect
    expect(origin.x + size.width <= 100 || origin.x >= 700 || origin.y + size.height <= 100 || origin.y >= 500).toBe(true)
    expect(Object.values(h.doc.relations)).toMatchObject([{ from: { kind: 'skill', id: items[0].id }, to: { kind: 'panel', id: 'agent' } }])
  })

  it('gives none to an agent on no canvas, and none the workspace does not have', async () => {
    expect(await api['agents.addSkill']({ workspaceId: 'ws', panelId: 'docked', name: 'pdf' })).toBe(false)
    expect(await api['agents.addSkill']({ workspaceId: 'ws', panelId: 'agent', name: 'nope' })).toBe(false)
    h.state = { trusted: false, skills: [skill('pdf')] }
    expect(await api['agents.addSkill']({ workspaceId: 'ws', panelId: 'agent', name: 'pdf' })).toBe(false)
    expect(h.doc.relations).toEqual({})
  })

  it('puts a skill on the canvas, installing it again when its files are missing', async () => {
    const source = { repo: 'a/b', ref: 'main', path: 'pdf' }
    h.state = { trusted: true, skills: [skill('pdf', { state: 'missing', id: 'x/pdf', source })] }
    expect(await api['canvas.addSkill']({ workspaceId: 'ws', canvasId: C, name: 'pdf', center: { x: 1000, y: 1000 } })).toBe(true)
    expect(h.install).toHaveBeenCalledWith({ skill: { id: 'x/pdf', name: 'pdf', description: 'About pdf', source } })
    const [item] = Object.values(h.doc.canvases[C].skills)
    expect(item).toMatchObject({ names: ['pdf'], rect: { origin: { x: 880, y: 980 } } })
  })
})
