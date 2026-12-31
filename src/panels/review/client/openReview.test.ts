import { beforeEach, expect, it, vi } from 'vitest'
import { MAIN_WINDOW, applyOp, createDocument, opChanges, placementOf, type DocBatch, type DocChange, type WorkspaceDocument } from '@workspace/document/contract'

const h = vi.hoisted(() => ({
  doc: null as unknown as WorkspaceDocument,
  focused: null as string | null,
  op: vi.fn(async (_call: { panelId: string; op: unknown }): Promise<unknown> => true),
  focus: vi.fn(),
}))
vi.mock('@client/document', () => ({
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
  clientStateFor: () => ({ getSnapshot: () => ({ focusedPanelId: h.focused, activeTabs: {} }), focus: h.focus, setActiveTab: () => {} }),
  windowLayoutsFor: () => null,
}))
vi.mock('@kernel/rpc/client', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@kernel/rpc/client')>()),
  workspaceFor: () => ({ session: { op: h.op }, workspace: { info: async () => ({ root: '/root' }) } }),
}))

import { registerPanelDefinitions } from '@client/host'
import review from '../definition'
import { agentCheckout, openAgentChanges, openAreaChanges } from './openReview'

registerPanelDefinitions([review])

const at = { to: 'window' as const, windowId: MAIN_WINDOW }
const add = (id: string, type: 'review' | 'terminal', fields = {}) => {
  h.doc = applyOp(h.doc, { kind: 'addPanel', record: { id, type, title: id, fields }, at }).doc
}

beforeEach(() => {
  h.doc = createDocument()
  h.focused = null
  h.op.mockClear()
  h.focus.mockClear()
})

it('opens agent changes in a new panel, or moves a chosen review to the agent checkout', async () => {
  add('term', 'terminal')
  expect(await openAgentChanges({ workspaceId: 'ws', panelId: 'term', cwd: '/wt', turnId: 't' })).toBeTruthy()
  const created = Object.values(h.doc.panels).find((panel) => panel.type === 'review')!
  expect(created).toMatchObject({ title: 'Agent changes', fields: { repoPath: '/wt', request: { agentChanges: { panelId: 'term', turnId: 't' } } } })

  add('r1', 'review', { repoPath: '/repo' })
  expect(await openAgentChanges({ workspaceId: 'ws', panelId: 'term', cwd: '/wt', reviewPanelId: 'r1' })).toBe('r1')
  expect(h.op).toHaveBeenNthCalledWith(1, { panelId: 'r1', op: { kind: 'switchCheckout', path: '/wt' } })
  expect(h.op).toHaveBeenNthCalledWith(2, { panelId: 'r1', op: { kind: 'retarget', request: expect.objectContaining({ agentChanges: { panelId: 'term' } }) } })
  expect(await openAgentChanges({ workspaceId: 'ws', panelId: 'gone', cwd: '/wt' })).toBeNull()
})

it('places a new agent changes review where the caller picked', async () => {
  add('agent', 'terminal')
  const picked = { to: 'window' as const, windowId: 'picked' }
  const id = await openAgentChanges({ workspaceId: 'ws', panelId: 'agent', cwd: '/wt', sessionId: 'session', focusedFile: 'a.ts', at: picked })
  expect(h.doc.panels[id!]).toMatchObject({ fields: { request: { focusedFile: 'a.ts', agentChanges: { panelId: 'agent', sessionId: 'session' } } } })
  expect(placementOf(h.doc, id!)).toMatchObject({ kind: 'window', windowId: 'picked' })
})

it('finds an agent\'s checkout: its panel\'s worktree, else the workspace root', async () => {
  add('term', 'terminal')
  expect(await agentCheckout('ws', 'term')).toBe('/root')
  h.doc = { ...h.doc, worktrees: { wt: { id: 'wt', path: '/repo/wt', color: 'green', status: 'ready' } } }
  h.doc = applyOp(h.doc, { kind: 'updatePanel', id: 'term', patch: { worktreeId: 'wt' } }).doc
  expect(await agentCheckout('ws', 'term')).toBe('/repo/wt')
})

it('opens the changes of a canvas area in its worktree, next to a panel of it', () => {
  add('cv', 'terminal')
  h.doc = applyOp(h.doc, { kind: 'replacePanel', record: { id: 'cv', type: 'canvas', title: 'cv', canvasId: 'c', fields: {} } }).doc
  h.doc = applyOp(h.doc, { kind: 'setWorktree', worktree: { id: 'w', path: '/wt', color: 'blue', status: 'ready' } }).doc
  const rect = { origin: { x: 0, y: 0 }, size: { width: 100, height: 100 } }
  h.doc = applyOp(h.doc, { kind: 'addPanel', record: { id: 'agent', type: 'terminal', title: 'agent', fields: {} }, at: { to: 'canvas', canvasId: 'c', nodeId: 'n', stackId: 'k', rect } }).doc
  h.doc = applyOp(h.doc, { kind: 'addArea', canvasId: 'c', area: { id: 'a', title: 'API', worktreeId: 'w', rect: { origin: { x: -50, y: -50 }, size: { width: 500, height: 500 } } } }).doc
  const id = openAreaChanges('ws', 'a')!
  expect(h.doc.panels[id]).toMatchObject({ type: 'review', title: 'API changes', fields: { repoPath: '/wt', request: { agentChanges: { areaId: 'a' } } } })
  expect(placementOf(h.doc, id)).toMatchObject({ kind: 'node', dock: { canvasId: 'c' } })
  expect(openAreaChanges('ws', 'gone')).toBeNull()
  // An unbound area in it works in the same worktree.
  h.doc = applyOp(h.doc, { kind: 'addArea', canvasId: 'c', area: { id: 'inner', title: 'Sub', rect } }).doc
  const inner = openAreaChanges('ws', 'inner')!
  expect(h.doc.panels[inner]).toMatchObject({ fields: { repoPath: '/wt' } })
})
