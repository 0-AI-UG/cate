import { expect, it, vi } from 'vitest'
import type { Connections, WorkspaceConnection } from '@client/connections'
import type { LeaveOutcome, RunningWork } from '@runtime/workspaces/contract'
import { closeWarning, forgetWarning, stopOverlapping, stopWorkspace, stoppingWarning, stoppingWorkspaces } from './leaving'
import type { MachineList } from './machineList'

const claude: RunningWork = { kind: 'agents', label: 'Claude' }
const work: RunningWork[] = [claude, { kind: 'commands', label: 'npm' }]

it('warns once for one workspace and lists several', () => {
  const one = stoppingWarning([{ workspaceId: 'a', name: 'cate', work }], 'close')
  expect(one.message).toBe('Closing stops cate')
  expect(one.detail).toContain('Still running: Claude and npm.')
  const two = stoppingWarning([
    { workspaceId: 'a', name: 'cate', work },
    { workspaceId: 'b', name: 'server', work: work.slice(0, 1) },
  ], 'quit')
  expect(two.message).toBe('Quitting stops 2 workspaces')
  expect(two.detail).toContain('server: Claude')
})

/** Machines whose workspace `id` runs `work`. */
function machinesRunning(running: RunningWork[]) {
  const stop = vi.fn(async () => {})
  return { stop, machines: { work: async () => running, stop } as unknown as MachineList }
}

it('asks before a stop ends running work, and keeps the workspace on a no', async () => {
  const busy = machinesRunning([claude])
  const no = vi.fn(async () => false)
  expect(await stopWorkspace(busy.machines, 'a', no)).toBe(false)
  expect(no).toHaveBeenCalledWith([claude])
  expect(busy.stop).not.toHaveBeenCalled()
  expect(await stopWorkspace(busy.machines, 'a', async () => true)).toBe(true)
  expect(busy.stop).toHaveBeenCalledExactlyOnceWith('a')

  const idle = machinesRunning([])
  expect(await stopWorkspace(idle.machines, 'a', no)).toBe(true)
  expect(no).toHaveBeenCalledOnce()
  expect(idle.stop).toHaveBeenCalledOnce()
})

it('stops the workspace a nested folder overlaps, on the same machine, then opens the folder', async () => {
  const { machines, stop } = machinesRunning([claude])
  const retryNow = vi.fn()
  const connection = {
    state: { kind: 'refused', message: 'nested', overlaps: { id: 'outer', root: '/p', inside: true } },
    machine: { key: 'ssh:ssh studio' },
    retryNow,
  } as unknown as WorkspaceConnection
  expect(await stopOverlapping(machines, connection, async () => false)).toBe(false)
  expect(retryNow).not.toHaveBeenCalled()
  expect(await stopOverlapping(machines, connection, async () => true)).toBe(true)
  expect(stop).toHaveBeenCalledExactlyOnceWith('ssh:ssh studio/outer')
  expect(retryNow).toHaveBeenCalledOnce()
})

it('warns only about connected workspaces that close while work runs, on every machine', async () => {
  const connection = (idOnMachine: string, outcome: Partial<LeaveOutcome>, kind = 'connected') => ({
    workspaceId: idOnMachine, idOnMachine, state: { kind },
    machine: { api: { workspaces: { whenLeft: async ({ id }: { id: string }) => (id === idOnMachine ? { stops: true, otherDevices: [], work: [claude], ...outcome } : null) } } },
  })
  const all = [
    connection('busy', {}), connection('idle', { work: [] }), connection('kept', { stops: false }),
    connection('offline', {}, 'offline'), connection('elsewhere', {}),
  ]
  const connections = { get: (id: string) => all.find((c) => c.workspaceId === id), getSnapshot: () => all } as unknown as Connections
  const machines = { get: (id: string) => ({ name: id }) } as unknown as MachineList
  expect(await closeWarning(machines, connections, ['idle', 'kept', 'offline', 'unknown'])).toBeNull()
  expect((await closeWarning(machines, connections, ['idle', 'kept', 'offline', 'busy']))?.message).toBe('Closing stops busy')
  expect((await stoppingWorkspaces(machines, connections)).map((w) => w.workspaceId)).toEqual(['busy', 'elsewhere'])
})

it('forgetting a machine asks about the work in the workspaces open on it, not on others', async () => {
  const open = ['paired:m/busy', 'this/other'].map((workspaceId) => ({
    workspaceId, idOnMachine: 'x', state: { kind: 'connected' },
    machine: { api: { workspaces: { whenLeft: async () => ({ stops: true, otherDevices: [], work: [claude] }) } } },
  }))
  const connections = { get: (id: string) => open.find((c) => c.workspaceId === id), getSnapshot: () => open } as unknown as Connections
  const machines = { get: (id: string) => ({ name: id }), machine: (key: string) => ({ name: key, kind: key === 'ssh:x' ? 'ssh' : 'paired' }) } as unknown as MachineList
  const busy = await forgetWarning(machines, connections, 'paired:m')
  expect(busy.message).toBe('Forget paired:m?')
  expect(busy.detail).toContain('Forgetting stops paired:m/busy.\nStill running: Claude.')
  expect(busy.detail).not.toContain('other')
  expect(await forgetWarning(machines, connections, 'ssh:x')).toEqual({ message: 'Forget ssh:x?', detail: 'Its workspaces stay on it.' })
})
