import { beforeEach, expect, it, vi } from 'vitest'

const h = vi.hoisted(() => ({
  openable: vi.fn(async ({ id }: { id: string }) => ({ path: id.startsWith('/repo') ? id : '/data/screenshots/copy.png' })),
  start: vi.fn(async (_request: object) => ({ panelId: 'started' })),
  open: vi.fn(async (_workspaceId: string, target: { path: string }): Promise<string | null> => `panel of ${target.path}`),
}))
vi.mock('@kernel/rpc/client', async (original) => ({ ...await original<object>(), runtimeFor: () => ({ agents: { openable: h.openable, start: h.start } }) }))
vi.mock('./placement', async (original) => ({ ...await original<object>(), atSpot: (_w: string, _p: object, make: (at: object) => unknown) => make({ to: 'canvas', nodeId: 'picked' }) }))
vi.mock('@client/host', async (original) => ({ ...await original<object>(), openLink: h.open }))

import { createActionHandlers } from './actions'

const actions = createActionHandlers({} as never)
beforeEach(() => { vi.clearAllMocks() })

it('opens a file of a chat where the runtime says it can be read', async () => {
  const open = (id: string, subagentId?: string) => actions['agents.openFile']({ workspaceId: 'w', panelId: 'p', id, subagentId })
  expect(await open('/repo/plan.md')).toBe('panel of /repo/plan.md')
  expect(await open('/private/tmp/scratchpad/shot.png', 'child')).toBe('panel of /data/screenshots/copy.png')
  expect(h.openable).toHaveBeenLastCalledWith({ panelId: 'p', id: '/private/tmp/scratchpad/shot.png', subagentId: 'child' })
})

it('says in words why a file of a chat does not open', async () => {
  h.openable.mockRejectedValueOnce(new Error('shot.png is no longer there.'))
  await expect(actions['agents.openFile']({ workspaceId: 'w', panelId: 'p', id: '/tmp/shot.png' })).rejects.toThrow('shot.png is no longer there.')
  expect(h.open).not.toHaveBeenCalled()
})

it('starts an agent at the spot the person picked', async () => {
  const spot = { rect: { x: 1, y: 2, width: 3, height: 4 } }
  await actions['agents.start']({ workspaceId: 'w', prompt: 'go', agentId: 'claude-code', worktree: false, placement: { canvasPanelId: 'cp', spot } })
  expect(h.start).toHaveBeenCalledWith({ prompt: 'go', agentId: 'claude-code', at: { to: 'canvas', nodeId: 'picked' } })
})
