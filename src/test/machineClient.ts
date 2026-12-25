// A client of a daemon over its local socket, as the app is one: one link,
// the machine's channel and a channel per workspace.

import type { AnyCapability, CapabilityProxy, Link } from '@kernel/rpc/contract'
import { linkOver } from '@kernel/rpc/contract'
import { RpcClient, createCapabilityProxy } from '@kernel/rpc/client'
import { RUNTIME_VERSION } from '@runtime/daemon/contract'
import { dialLocal } from '@runtime/transports/node'
import { workspacesCapability } from '@runtime/workspaces/contract'

export interface TestDevice {
  clientId?: string
  name?: string
  publicKey?: string
}

export interface MachineClient {
  link: Link
  rpc: RpcClient
  /** A capability of the machine. */
  cap<C extends AnyCapability>(capability: C): CapabilityProxy<C>
  /** Opens a channel to a workspace; resolves once it is served. */
  open(id: string): Promise<RpcClient>
  /** Adds the folder and opens it. */
  openFolder(root: string): Promise<{ id: string; rpc: RpcClient }>
  /** Leaves the machine on purpose. */
  leave(): void
}

export async function clientOver(link: Link, device: TestDevice = {}): Promise<MachineClient> {
  const connect = async (channel: Link['machine']) => {
    const client = new RpcClient({
      version: RUNTIME_VERSION,
      helloTimeoutMs: 20_000,
      identity: {
        client: {
          clientId: device.clientId ?? 'c1',
          device: { name: device.name ?? 'laptop', publicKey: device.publicKey ?? 'fp' },
          features: [],
        },
      },
    })
    await client.attach(channel)
    return client
  }
  const rpc = await connect(link.machine)
  const cap = <C extends AnyCapability>(capability: C) => createCapabilityProxy(rpc, capability)
  const open = (id: string) => connect(link.open(id))
  return {
    link,
    rpc,
    cap,
    open,
    async openFolder(root) {
      const { id } = await cap(workspacesCapability).add({ root })
      return { id, rpc: await open(id) }
    },
    leave: () => link.machine.close('left'),
  }
}

export async function connectMachine(endpoint: string, device?: TestDevice): Promise<MachineClient> {
  return clientOver(linkOver(await dialLocal(endpoint), 'stream'), device)
}
