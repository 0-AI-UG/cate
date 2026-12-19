import { expect, it, vi } from 'vitest'
import type { ShellTransports, WorkspaceConnection, WorkspaceConnections } from '@client/connections'
import type { RunningWork } from '@runtime/daemon/contract'
import { BackgroundRuntimes, stopOverlapping, stopRunningAt } from './background'
import { closeWarning, stoppingWarning } from './leaving'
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
  expect(one.message).toBe('Closing stops cate')
  expect(one.detail).toContain('Still running: Claude and npm.')
  const two = stoppingWarning([
    { workspaceId: 'a', name: 'cate', work, startsAgain: true },
    { workspaceId: 'b', name: 'server', work: work.slice(0, 1), startsAgain: false },
  ], 'quit')
  expect(two.message).toBe('Quitting stops 2 workspaces')
  expect(two.detail).toContain('server: Claude')
  expect(two.detail).toContain('server can only be started again on its own machine.')
})

const claude: RunningWork = { kind: 'agents', label: 'Claude' }

/** A connection to a runtime with `work`, which stops when asked to. */
function runtimeWith(work: RunningWork[], { stops = true } = {}) {
  const listeners = new Set<() => void>()
  const connection = {
    state: { kind: 'connected' } as { kind: string },
    startsRuntime: true,
    subscribe: (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener) } },
    runtime: { runtime: {
      whenLeft: async () => ({ stops, otherDevices: [], work }),
      stop: vi.fn(async () => {
        connection.state = { kind: 'stopped' }
        for (const listener of [...listeners]) listener()
      }),
    } },
  }
  return connection
}
const reaching = (connection: unknown) => {
  const reach = vi.fn(async (_target: unknown, use: (c: WorkspaceConnection) => Promise<unknown>) => use(connection as WorkspaceConnection))
  return { reach, connections: { reach } as unknown as WorkspaceConnections }
}

it('asks before a stop ends running work, and keeps the workspace on a no', async () => {
  const busy = runtimeWith([claude])
  const { connections } = reaching(busy)
  const target = { kind: 'local', root: '/p/a' } as const
  const no = vi.fn(async () => false)
  expect(await stopRunningAt(connections, target, no)).toBe(false)
  expect(no).toHaveBeenCalledWith([claude])
  expect(busy.runtime.runtime.stop).not.toHaveBeenCalled()
  expect(await stopRunningAt(connections, target, async () => true)).toBe(true)
  expect(busy.runtime.runtime.stop).toHaveBeenCalledOnce()

  const idle = runtimeWith([])
  expect(await stopRunningAt(reaching(idle).connections, target, no)).toBe(true)
  expect(no).toHaveBeenCalledOnce()
  expect(idle.runtime.runtime.stop).toHaveBeenCalledOnce()
})

it('stops the workspace a nested folder overlaps, on the same machine, then opens the folder', async () => {
  const running = runtimeWith([claude])
  const { reach, connections } = reaching(running)
  const machine = { kind: 'ssh', target: { destination: 'studio' } }
  const refused = {
    state: { kind: 'refused', message: 'nested', overlaps: { root: '/p', inside: true } } as { kind: string },
    target: { kind: 'machine', machine, root: '/p/app' },
    retryNow: vi.fn(() => { refused.state = { kind: 'connected' } }),
    subscribe: () => () => {},
  }
  const connection = refused as unknown as WorkspaceConnection
  expect(await stopOverlapping(connections, connection, async () => false)).toBe(false)
  expect(refused.retryNow).not.toHaveBeenCalled()
  expect(await stopOverlapping(connections, connection, async () => true)).toBe(true)
  expect(reach).toHaveBeenLastCalledWith({ kind: 'machine', machine, root: '/p' }, expect.any(Function))
  expect(refused.state.kind).toBe('connected')
})

it('warns before closing only about connected workspaces that stop while work runs', async () => {
  const offline = { ...runtimeWith([claude]), state: { kind: 'offline' } }
  const open: Record<string, unknown> = { busy: runtimeWith([claude]), idle: runtimeWith([]), kept: runtimeWith([claude], { stops: false }), offline }
  const connections = { get: (id: string) => open[id] } as unknown as WorkspaceConnections
  const workspaces = { get: (id: string) => ({ name: id }) } as unknown as WorkspaceList
  expect(await closeWarning(workspaces, connections, ['idle', 'kept', 'offline', 'unknown'])).toBeNull()
  expect((await closeWarning(workspaces, connections, ['idle', 'kept', 'offline', 'busy']))?.message).toBe('Closing stops busy')
})
