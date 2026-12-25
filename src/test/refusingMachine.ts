// A real connection to a fake computer that can refuse this client for a
// while, as one does while it is updated.

import { vi } from 'vitest'
import { Connections, createClientIdentity } from '@client/connections'
import { setMachineResolver } from '@kernel/rpc/client'
import { RpcError } from '@kernel/rpc/contract'
import { MACHINE_CAPABILITIES, WORKSPACE_CAPABILITIES } from '@panels/capabilities'
import { FakeMachine } from './fakeMachine'

export function connectRefusingMachine() {
  let refusal: RpcError | null = null
  const machine = new FakeMachine({ refuse: () => refusal })
  const connections = new Connections({
    capabilities: { machine: MACHINE_CAPABILITIES, workspace: WORKSPACE_CAPABILITIES },
    identity: createClientIdentity({ device: { name: 'test', publicKey: 'FP' }, features: [] }),
    version: '9.0.0',
    transports: { dialLocal: machine.dial },
    backoff: { initialMs: 10, maxMs: 10, factor: 1 },
  })
  const connection = connections.connect('m', { kind: 'this' })
  const stopResolver = setMachineResolver((key) => connections.machine(key)?.api ?? null)
  const reaches = (kind: string) => vi.waitFor(() => {
    if (connection.state.kind !== kind) throw new Error(`still ${connection.state.kind}`)
  })
  return {
    machine,
    async refuse() {
      refusal = new RpcError('rejected', 'not now')
      machine.dropAll()
      await reaches('refused')
    },
    async acceptAgain() {
      refusal = null
      connection.retryNow()
      await reaches('connected')
    },
    dispose() {
      stopResolver()
      connections.dispose()
    },
  }
}
