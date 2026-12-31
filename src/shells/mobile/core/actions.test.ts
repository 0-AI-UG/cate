import { beforeEach, expect, it, vi } from 'vitest'

const h = vi.hoisted(() => ({
  openable: vi.fn(async ({ id }: { id: string }) => ({ path: id.startsWith('/repo') ? id : '/repo/.cate/tmp/copy.png' })),
  upload: vi.fn(async (_sources: { path: string; bytes?(): Promise<Uint8Array> }[], _target: object) => ['/repo/wt/.cate/tmp/photo.jpg']),
  start: vi.fn(async (_request: object) => ({ panelId: 'started' })),
  open: vi.fn(async (_workspaceId: string, target: { path: string }): Promise<string | null> => `panel of ${target.path}`),
}))
vi.mock('@kernel/rpc/client', async (original) => ({ ...await original<object>(), workspaceFor: () => ({ agents: { openable: h.openable, start: h.start } }) }))
vi.mock('@workspace/files/client', async (original) => ({ ...await original<object>(), fileRefs: { upload: h.upload } }))
vi.mock('./placement', async (original) => ({ ...await original<object>(), atSpot: (_w: string, _p: object, make: (at: object) => unknown) => make({ to: 'canvas', nodeId: 'picked' }) }))
vi.mock('@client/host', async (original) => ({ ...await original<object>(), openLink: h.open }))

import { createActionHandlers } from './actions'

const actions = createActionHandlers({} as never)
beforeEach(() => { vi.clearAllMocks() })

it('opens a file of a chat where the runtime says it can be read', async () => {
  const open = (id: string, subagentId?: string) => actions['agents.openFile']({ workspaceId: 'w', panelId: 'p', id, subagentId })
  expect(await open('/repo/plan.md')).toBe('panel of /repo/plan.md')
  expect(await open('/private/tmp/scratchpad/shot.png', 'child')).toBe('panel of /repo/.cate/tmp/copy.png')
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

it('uploads an attachment into the agent\'s checkout, like a file dropped on the desktop', async () => {
  const attach = () => actions['agents.attach']({ workspaceId: 'w', near: '/repo/wt', name: 'photo.jpg', data: btoa('jpg') })
  expect(await attach()).toEqual({ ok: true, path: '/repo/wt/.cate/tmp/photo.jpg' })
  const [[source], target] = h.upload.mock.calls[0]
  expect(target).toEqual({ workspaceId: 'w', near: '/repo/wt' })
  expect(source).toMatchObject({ path: 'photo.jpg', kind: 'file', size: 3 })
  expect(new TextDecoder().decode(await source.bytes!())).toBe('jpg')
  h.upload.mockRejectedValueOnce(new Error('1 item(s) could not be copied'))
  expect(await attach()).toEqual({ ok: false, message: '1 item(s) could not be copied' })
})
