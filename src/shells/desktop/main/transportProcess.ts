// The transport process: a utility process holding every connection the
// desktop client makes to a runtime. Main sends it a port
// per dial and only brokers; the bytes run here, so a busy main never stalls
// a workspace. What only main does it asks main for (transportProtocol.ts).

import os from 'node:os'
import { askpassPrompting } from '@runtime/daemon/desktop'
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
    return createShellTransportHost({
      startLocal: () => channel.call('startLocal', []),
      ensureMachineRuntime: (machine) => channel.call('ensureMachineRuntime', [machine]),
      ...(init.build ? { build: init.build } : {}),
      ...(init.askpass ? { prompting: askpassPrompting(init.askpass, (owner) => { void channel.call('withdrawPrompts', [owner]).catch(() => {}) }) } : {}),
      deviceKeys: () => init.deviceKeys,
      deviceName: () => init.deviceName || os.hostname().replace(/\.local$/, ''),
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
