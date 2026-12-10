// The transport process: a utility process holding every connection the
// desktop client makes to a runtime (architecture 15). Main sends it a port
// per dial and only brokers; the bytes run here, so a busy main never stalls
// a workspace. What only main does it asks main for (transportProtocol.ts).

import os from 'node:os'
import { askpassPrompting } from '@runtime/daemon/desktop'
import { KNOWN_RUNTIMES_DOCUMENT, KnownRuntimes } from '@runtime/pairing/client'
import { bridgePipe, type MainPort } from './pipes'
import { createShellTransportHost, type ShellTransportDeps, type ShellTransportHost } from './transports'
import { createCallChannel, type MainCalls, type TransportCalls, type TransportInit, type TransportMessage } from './transportProtocol'

export interface TransportParent {
  on(event: 'message', listener: (event: { data: unknown; ports: MainPort[] }) => void): unknown
  postMessage(message: TransportMessage, transfer?: unknown[]): void
}

/** Serves main's calls; `seams` replace parts of the host in tests. */
export function serveTransports(parent: TransportParent, seams: Partial<ShellTransportDeps> = {}): void {
  let host: ShellTransportHost | null = null
  const channel = createCallChannel<TransportCalls, MainCalls>((message) => parent.postMessage(message), {
    async dial(ports, target) {
      const port = ports[0] as MainPort | undefined
      if (!port) throw new Error('no port')
      if (!host) throw new Error('not started')
      try {
        bridgePipe(await host.dial(target), port)
      } catch (err) {
        port.close()
        throw err
      }
    },
    async pair(_ports, request) {
      if (!host) throw new Error('not started')
      return host.pair(request)
    },
  })

  function start(init: TransportInit): ShellTransportHost {
    const store = {
      get: async (name: string) => (name === KNOWN_RUNTIMES_DOCUMENT ? channel.call('readKnownRuntimes', []) : undefined),
      set: async (name: string, value: unknown) => {
        if (name === KNOWN_RUNTIMES_DOCUMENT) await channel.call('writeKnownRuntimes', [value])
      },
    }
    return createShellTransportHost({
      startLocal: (root) => channel.call('startLocal', [root]),
      ensureMachineRuntime: (machine) => channel.call('ensureMachineRuntime', [machine]),
      ...(init.build ? { build: init.build } : {}),
      ...(init.askpass ? { prompting: askpassPrompting(init.askpass, (owner) => { void channel.call('withdrawPrompts', [owner]).catch(() => {}) }) } : {}),
      deviceKeys: () => init.deviceKeys,
      deviceName: () => init.deviceName || os.hostname().replace(/\.local$/, ''),
      pins: new KnownRuntimes(store as ConstructorParameters<typeof KnownRuntimes>[0]),
      ...(init.connectUrl ? { connectUrl: init.connectUrl } : {}),
      ...seams,
    })
  }

  parent.on('message', ({ data, ports }) => {
    const message = data as TransportMessage
    if (message.t === 'init') host = start(message.init)
    else channel.receive(message, ports)
  })
}

const parentPort = (process as unknown as { parentPort?: TransportParent }).parentPort
if (parentPort) serveTransports(parentPort)
