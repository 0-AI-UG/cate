import { beforeEach, expect, it, vi } from 'vitest'

const h = vi.hoisted(() => ({
  preview: vi.fn(async (): Promise<unknown> => ({ type: 'image/jpeg', data: 'AAAA' })),
  store: vi.fn(async (name: string) => ({ path: `/data/screenshots/${name}` })),
  start: vi.fn(async (_request: object) => ({ panelId: 'started' })),
  open: vi.fn(async (_workspaceId: string, target: { path: string }): Promise<string | null> => `panel of ${target.path}`),
}))
vi.mock('@kernel/rpc/client', async (original) => ({ ...await original<object>(), runtimeFor: () => ({ agents: { preview: h.preview, start: h.start } }) }))
vi.mock('@workspace/files/client', async (original) => ({ ...await original<object>(), fsClient: () => ({ storeScreenshot: h.store }) }))
vi.mock('./placement', async (original) => ({ ...await original<object>(), atSpot: (_w: string, _p: object, make: (at: object) => unknown) => make({ to: 'canvas', nodeId: 'picked' }) }))
vi.mock('@client/host', async (original) => ({ ...await original<object>(), openLink: h.open }))

import { createActionHandlers } from './actions'

const actions = createActionHandlers({} as never)
beforeEach(() => { vi.clearAllMocks() })

it('opens a file of a chat where files open, by its path', async () => {
  expect(await actions['agents.openFile']({ workspaceId: 'w', panelId: 'p', id: '/repo/plan.md' })).toBe('panel of /repo/plan.md')
  expect(h.preview).not.toHaveBeenCalled()
})

it('opens an image pasted into the CLI from a file, stored the first time only', async () => {
  const open = (id: string, subagentId?: string) => actions['agents.openFile']({ workspaceId: 'w', panelId: 'p', id, subagentId })
  expect(await open('uuid#0')).toBe('panel of /data/screenshots/pasted.jpg')
  expect(await open('uuid#0')).toBe('panel of /data/screenshots/pasted.jpg')
  expect(h.store).toHaveBeenCalledTimes(1)
  h.preview.mockResolvedValueOnce(null)
  expect(await open('uuid#0', 'child')).toBeNull()
  expect(h.preview).toHaveBeenLastCalledWith({ panelId: 'p', id: 'uuid#0', subagentId: 'child' })
})

it('starts an agent at the spot the person picked', async () => {
  const spot = { rect: { x: 1, y: 2, width: 3, height: 4 } }
  await actions['agents.start']({ workspaceId: 'w', prompt: 'go', agentId: 'claude-code', worktree: false, placement: { canvasPanelId: 'cp', spot } })
  expect(h.start).toHaveBeenCalledWith({ prompt: 'go', agentId: 'claude-code', at: { to: 'canvas', nodeId: 'picked' } })
})
