// The raw sockets behind the renderer's `ShellTransports`,
// run in the transport process so no connection's bytes pass main.
// This machine: the socket main started (or found). A machine commands run
// on: the bridge over ssh or wsl.exe. A paired one: the portable network
// dialer (runtime/transports) over Node's WebSocket, mDNS and WebRTC, so the
// renderer only ever sees a message pipe that is already encrypted.

import type { ByteDuplex } from '@kernel/rpc/contract'
import { isMachine, machineKey, type Machine } from '@runtime/daemon/contract'
import { dialMachine as dialMachineBridge, NotInstalledError, type SshPrompting } from '@runtime/daemon/desktop'
import { pairingErrorMessage } from '@runtime/pairing/client'
import type { KeyPair, MessagePortLike } from '@runtime/security/contract'
import { createNetworkDialer, NetworkUnreachableError, type SameNetworkDialer } from '@runtime/transports/client'
import { connectLoopback, dialLocal, discoverRuntime, loadNodePeerConnection, nodeWebSocketFactory, socketDuplex } from '@runtime/transports/node'
import type { NetworkTarget } from '@runtime/transports/contract'
import type { TransportTarget } from './transportProtocol'

export interface ShellTransportDeps {
  /** Main starts this machine's runtime, or finds it running: its socket. */
  startLocal(): Promise<string>
  /** Main installs the runtime on a machine (with its progress). */
  ensureMachineRuntime(machine: Machine): Promise<void>
  /** The runtime build machines run. */
  build?: string
  prompting?: SshPrompting
  deviceKeys(): KeyPair
  deviceName(): string
  connectUrl?: string
  /** Seams for tests. */
  dialSocket?: (endpoint: string) => Promise<ByteDuplex>
  dialBridge?: typeof dialMachineBridge
  sameNetwork?: SameNetworkDialer
  cateConnect?: (machineId: string) => Promise<MessagePortLike>
}

export interface ShellTransportHost {
  dial(target: TransportTarget): Promise<ByteDuplex>
  /** Pairs; a failure carries only the words to show. */
  pair(request: { link: string; deviceName?: string }): Promise<NetworkTarget>
}

export async function dialLoopbackTcp(port: number): Promise<ByteDuplex> {
  if (!Number.isInteger(port) || port < 1 || port > 65_535) throw new Error(`invalid port ${port}`)
  return socketDuplex(await connectLoopback(port))
}

export function createShellTransportHost(deps: ShellTransportDeps): ShellTransportHost {
  const dialSocket = deps.dialSocket ?? dialLocal
  const dialBridge = deps.dialBridge ?? dialMachineBridge
  const network = createNetworkDialer({
    deviceKeys: deps.deviceKeys,
    deviceName: deps.deviceName,
    webSocket: nodeWebSocketFactory,
    discover: (id, signal) => discoverRuntime(id, { signal }),
    createPeer: loadNodePeerConnection,
    ...(deps.connectUrl ? { connectUrl: deps.connectUrl } : {}),
    ...(deps.cateConnect ? { cateConnect: deps.cateConnect } : {}),
    ...(deps.sameNetwork ? { sameNetwork: deps.sameNetwork } : {}),
  })

  // One dial per machine at a time, whichever window asks: the first signs in
  // (and asks for a password once), the next ones reuse its shared connection.
  const dialingMachines = new Map<string, Promise<unknown>>()
  function dialMachine(machine: Machine): Promise<ByteDuplex> {
    if (!isMachine(machine)) return Promise.reject(new Error('invalid machine'))
    const { build, prompting } = deps
    const key = machineKey(machine)
    const dial = (dialingMachines.get(key) ?? Promise.resolve()).catch(() => {}).then(async () => {
      if (!build) throw new Error('This build of Cate has no build id, so it cannot run its runtime on another machine.')
      try {
        return await dialBridge(machine, { build, prompting })
      } catch (err) {
        if (!(err instanceof NotInstalledError)) throw err
        await deps.ensureMachineRuntime(machine)
        return dialBridge(machine, { build, prompting })
      }
    })
    dialingMachines.set(key, dial)
    void dial.finally(() => { if (dialingMachines.get(key) === dial) dialingMachines.delete(key) }).catch(() => {})
    return dial
  }

  return {
    dial(target) {
      switch (target.kind) {
        case 'local': return deps.startLocal().then(dialSocket)
        case 'command': return dialMachine(target.machine)
        case 'network': return network.dialNetwork(target.target)
        case 'loopbackTcp': return dialLoopbackTcp(target.port)
      }
    },
    async pair(request) {
      try {
        return await network.pair(request)
      } catch (err) {
        throw new Error(err instanceof NetworkUnreachableError ? err.message : pairingErrorMessage(err))
      }
    },
  }
}
