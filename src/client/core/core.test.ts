// The client core over two machines, as a shell starts it.

import { afterEach, expect, it, vi } from 'vitest'
import { machineFor, workspaceFor } from '@kernel/rpc/client'
import { createMemoryDeviceStore } from '@kernel/state/contract'
import { clientStateFor } from '@client/document'
import { MACHINE_CAPABILITIES, WORKSPACE_CAPABILITIES } from '@panels/capabilities'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { FakeMachine, fakeEntry, fakeWorkspace } from '../../test/fakeMachine'
import { startClientCore, type ClientCore } from './index'

let core: ClientCore | undefined
afterEach(() => core?.dispose())

it('keeps the same folder on two machines apart: its state and its views', async () => {
  const machine = () => {
    const fake = new FakeMachine()
    fake.list = [fakeEntry('a', '/srv/app')]
    fake.workspaces.set('a', fakeWorkspace('/srv/app'))
    return fake
  }
  const [here, box] = [machine(), machine()]
  const deviceStore = createMemoryDeviceStore()
  core = await startClientCore({
    device: { name: 'd', publicKey: 'FP' },
    features: [],
    deviceStore,
    transports: { dialLocal: here.dial, dialCommand: () => box.dial() },
    version: '9.0.0',
    panels: PANEL_DEFINITIONS,
    capabilities: { machine: MACHINE_CAPABILITIES, workspace: WORKSPACE_CAPABILITIES },
  })
  const { machines } = core
  machines.start()
  const key = await machines.addMachine({ kind: 'ssh', target: { destination: 'u@box' } })
  machines.connect(key)
  await vi.waitFor(() => expect(machines.getSnapshot().entries).toHaveLength(2))
  const ids = machines.getSnapshot().entries.map((entry) => entry.id)
  for (const id of ids) await machines.open(id)
  expect(workspaceFor(ids[0]!)).not.toBe(workspaceFor(ids[1]!))
  expect(machineFor('this')).not.toBe(machineFor(key))

  ids.forEach((id, x) => clientStateFor(id)!.setViewport('c1', { x, y: 0, zoom: 1 }))
  expect(await deviceStore.get('workspace-views')).toEqual({
    [ids[0]!]: { c1: { x: 0, y: 0, zoom: 1 } },
    [ids[1]!]: { c1: { x: 1, y: 0, zoom: 1 } },
  })
})
