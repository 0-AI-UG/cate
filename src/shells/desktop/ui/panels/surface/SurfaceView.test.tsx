import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { MAIN_WINDOW, applyOp, createDocument, type PanelRecord, type WorkspaceDocument } from '@workspace/document/contract'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const h = vi.hoisted(() => ({ doc: null as unknown as WorkspaceDocument, propose: vi.fn((_change: unknown) => ({ ok: true })) }))
vi.mock('@client/document', () => ({ documentStoreFor: () => ({ getSnapshot: () => h.doc, propose: h.propose }) }))
vi.mock('../../client/document', () => ({ useDocument: (_ws: string, select: (doc: WorkspaceDocument) => unknown) => select(h.doc) }))
vi.mock('@client/connections', () => ({ clientHas: () => true, cachedWorkspaceRoot: () => '/repo' }))

import { installMockClientUi } from '../../../../../test/clientUi'
import SurfaceView from './SurfaceView'
import { registerPanelDefinitions, surfaceReplacement } from '@client/host'
import { PANEL_DEFINITIONS } from '@panels/definitions'

const surface: PanelRecord = { id: 'p1', type: 'surface', title: 'Open a surface', worktreeId: 'wt', fields: {} }
let host: HTMLDivElement
let root: Root

beforeEach(() => {
  registerPanelDefinitions(PANEL_DEFINITIONS)
  h.propose.mockClear()
  h.doc = applyOp(createDocument(), { kind: 'addPanel', record: surface, at: { to: 'window', windowId: MAIN_WINDOW } }).doc
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
})

const show = () => {
  act(() => root.render(<SurfaceView workspaceId="ws" panelId="p1" record={surface} session={null as never} send={async () => undefined} snapshot={null} visible focused={false} />))
  return [...host.querySelectorAll('button')]
}

it('asks which checkout to create a terminal in, as an empty window does', async () => {
  const meta = (id: string, path: string) => ({ id, path, branch: id, status: 'ready', isPrimary: path === '/repo', color: '#fff' })
  h.doc = { ...h.doc, worktrees: { main: meta('main', '/repo'), fix: meta('fix', '/repo-fix') } as never }
  const showContextMenu = vi.fn(async (_items: { id?: string; label?: string }[]): Promise<string | null> => null)
  installMockClientUi({ showContextMenu: showContextMenu as never })
  const pick = async () => {
    const terminal = show().find((b) => b.textContent?.startsWith('Terminal'))!
    await act(async () => terminal.click())
  }
  await pick()
  expect(showContextMenu.mock.calls[0][0].map((item) => item.id)).toEqual(['new:terminal:main', 'new:terminal:fix'])
  expect(h.propose).not.toHaveBeenCalled()
  showContextMenu.mockResolvedValue('new:terminal:fix')
  await pick()
  expect(h.propose.mock.calls[0][0]).toMatchObject({ kind: 'replacePanel', record: { id: 'p1', type: 'terminal', worktreeId: 'fix', fields: { cwd: '/repo-fix' } } })
})

it('replaces the surface with the picked type under the same id', async () => {
  const buttons = show()
  expect(buttons.map((b) => b.textContent)).not.toContain('Open a surface')
  await act(async () => buttons.find((b) => b.textContent?.startsWith('Review'))!.click())
  expect(h.propose).toHaveBeenCalledTimes(1)
  const change = h.propose.mock.calls[0][0] as { kind: string; record: PanelRecord }
  expect(change).toEqual({ kind: 'replacePanel', record: { id: 'p1', type: 'review', title: 'Review', worktreeId: 'wt', fields: { repoPath: '' } } })
  // The runtime applies it as a replacement: same id and placement, new type.
  const next = applyOp(h.doc, change as never)
  expect(next.error).toBeUndefined()
  expect(next.doc.panels.p1.type).toBe('review')
})

it('does not turn a surface into a surface or into an unknown type', () => {
  expect(surfaceReplacement(h.doc, surface.id, 'surface')).toBeNull()
  expect(surfaceReplacement(h.doc, surface.id, 'nope' as never)).toBeNull()
})
