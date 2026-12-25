import { afterEach, expect, it, vi } from 'vitest'
import { Connections, createClientIdentity } from '@client/connections'
import { MACHINE_CAPABILITIES, WORKSPACE_CAPABILITIES } from '@panels/capabilities'
import { createFakeDesktop } from '../../../test/fakeDesktop'
import { FakeMachine, fakeWorkspace } from '../../../test/fakeMachine'
import { prepareWebviewPartitions } from './webviews'

const cleanup: (() => void)[] = []
afterEach(() => { for (const fn of cleanup.splice(0)) fn() })

it('prepares a partition per workspace of a machine, kept over a drop and released when it closes', async () => {
  const machine = (machineId: string) => {
    const fake = new FakeMachine({ info: { machineId } })
    fake.workspaces.set('w', fakeWorkspace())
    return fake
  }
  const [here, box] = [machine('here'), machine('box')]
  const connections = new Connections({
    identity: createClientIdentity({ device: { name: 'd', publicKey: 'FP' }, features: [] }),
    capabilities: { machine: MACHINE_CAPABILITIES, workspace: WORKSPACE_CAPABILITIES },
    version: '9.0.0',
    backoff: { initialMs: 1 },
    transports: { dialLocal: here.dial, dialCommand: () => box.dial() },
  })
  const { api } = createFakeDesktop()
  const partitionFor = vi.spyOn(api.web, 'partitionFor')
  const release = vi.spyOn(api.web, 'release')
  const partitions = prepareWebviewPartitions(api, connections)
  cleanup.push(() => partitions.dispose(), () => connections.dispose())

  connections.open('this/w', connections.connect('this', { kind: 'this' }), 'w')
  connections.open('box/w', connections.connect('box', { kind: 'ssh', target: { destination: 'box' } }), 'w')
  await vi.waitFor(() => expect(partitions.ready()).toHaveLength(2))
  // The same folder on two machines: two partitions, each on its own network.
  expect(partitionFor.mock.calls.map(([workspace]) => workspace)).toEqual(expect.arrayContaining([
    { machineId: 'here', workspaceId: 'w', reachesClientNetwork: true },
    { machineId: 'box', workspaceId: 'w', reachesClientNetwork: false },
  ]))
  expect(partitions.partition('this/w')).toBe('persist:ws-here-w')
  expect(partitions.workspaceOf('persist:ws-box-w')).toBe('box/w')

  here.dropAll()
  await vi.waitFor(() => expect(here.dials).toBe(2))
  await vi.waitFor(() => expect(connections.get('this/w')!.state.kind).toBe('connected'))
  expect(partitionFor).toHaveBeenCalledTimes(2)

  connections.close('box/w')
  expect(release).toHaveBeenCalledExactlyOnceWith('persist:ws-box-w')
  expect(partitions.ready()).toEqual(['this/w'])
})
