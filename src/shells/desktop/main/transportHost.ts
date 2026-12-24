// Main's side of the transport process (transportProcess.ts): started on the
// first call, started again on the next one after it exits. Its connections
// end with it; clients reconnect as they do after any dropped connection.

import { MessageChannelMain, utilityProcess, type MessagePortMain, type UtilityProcess } from 'electron'
import { createLogger } from '@kernel/log/contract'
import type { PairResult } from '../contract'
import { createCallChannel, type MainCalls, type TransportCalls, type TransportInit, type TransportMessage, type TransportTarget } from './transportProtocol'

const log = createLogger('transports')

export interface TransportHost {
  /** Starts the process ahead of the first dial (app launch). */
  start(): void
  /** The renderer's end of a connection to `target`. */
  dial(target: TransportTarget): Promise<MessagePortMain>
  pair(request: { link: string; deviceName?: string }): Promise<PairResult>
}

type MainHandlers = { [K in keyof MainCalls]: MainCalls[K] }

export function createTransportHost(opts: { entry: string; init(): TransportInit; services: MainHandlers }): TransportHost {
  let current: { proc: UtilityProcess; channel: ReturnType<typeof makeChannel> } | null = null

  function makeChannel(proc: UtilityProcess) {
    const { services } = opts
    return createCallChannel<MainCalls, TransportCalls>(
      (message, ports) => proc.postMessage(message, ports as MessagePortMain[] | undefined),
      {
        startLocal: (_ports, root) => services.startLocal(root),
        ensureMachineRuntime: (_ports, machine) => services.ensureMachineRuntime(machine),
        readKnownRuntimes: () => services.readKnownRuntimes(),
        writeKnownRuntimes: (_ports, value) => services.writeKnownRuntimes(value),
        withdrawPrompts: (_ports, owner) => services.withdrawPrompts(owner),
      },
    )
  }

  function running() {
    if (current) return current
    const proc = utilityProcess.fork(opts.entry, [], { serviceName: 'Cate Transports' })
    const channel = makeChannel(proc)
    const entry = { proc, channel }
    proc.on('message', (message: TransportMessage) => channel.receive(message, []))
    proc.on('exit', (code) => {
      if (current === entry) current = null
      log.warn('transport process exited (%s)', code)
      channel.failAll('the transport process exited')
    })
    proc.postMessage({ t: 'init', init: opts.init() } satisfies TransportMessage)
    current = entry
    return entry
  }

  return {
    start: () => { running() },
    async dial(target) {
      const { port1, port2 } = new MessageChannelMain()
      try {
        await running().channel.call('dial', [target], [port1])
      } catch (error) {
        port2.close()
        throw error
      }
      return port2
    },
    pair: (request) => running().channel.call('pair', [request]),
  }
}
