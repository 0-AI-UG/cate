import { expect, it } from 'vitest'
import type { ShellTransports, WorkspaceConnections } from '@client/connections'
import { BackgroundRuntimes } from './background'
import { stoppingWarning } from './leaving'
import type { WorkspaceList } from './workspaceList'

function setup(running: string[]) {
  const shown = [{ kind: 'local', id: 'local:/p/open', root: '/p/open', name: 'open' }]
  const recent = [...shown, { kind: 'local', id: 'local:/p/closed', root: '/p/closed', name: 'My Closed' }]
  const workspaces = {
    getSnapshot: () => ({ entries: shown, open: [] }),
    getRecentSnapshot: () => recent,
    subscribe: () => () => {},
  } as unknown as WorkspaceList
  // The open one's connection knows its canonical root.
  const connections = { get: (id: string) => (id === 'local:/p/open' ? { workspaceRoot: '/private/p/open' } : undefined) } as unknown as WorkspaceConnections
  const transports = { listLocal: async () => running.map((root) => ({ root })) } as unknown as ShellTransports
  return new BackgroundRuntimes({ transports, workspaces, connections })
}

it('lists running workspaces the sidebar does not show, by their remembered name', async () => {
  const background = setup(['/private/p/open', '/p/closed', '/p/served'])
  await background.refresh()
  expect(background.getSnapshot()).toEqual([
    { root: '/p/closed', name: 'My Closed' },
    { root: '/p/served', name: 'served' },
  ])
})

it('warns once for one workspace and lists several', () => {
  const work = [{ kind: 'agents' as const, label: 'Claude' }, { kind: 'commands' as const, label: 'npm' }]
  const one = stoppingWarning([{ workspaceId: 'a', name: 'cate', work, startsAgain: true }], 'close')
  expect(one.message).toBe('Closing stops cate. Stop it now?')
  expect(one.detail).toContain('Still running: Claude and npm.')
  const two = stoppingWarning([
    { workspaceId: 'a', name: 'cate', work, startsAgain: true },
    { workspaceId: 'b', name: 'server', work: work.slice(0, 1), startsAgain: false },
  ], 'quit')
  expect(two.message).toBe('Quitting stops 2 workspaces. Stop them now?')
  expect(two.detail).toContain('server: Claude')
  expect(two.detail).toContain('server can only be started again on its own machine.')
})
