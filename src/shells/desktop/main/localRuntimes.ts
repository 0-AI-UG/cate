// Starting this machine's runtime: main installs it and spawns the daemon;
// the transport process connects to the socket it hands back.

import { createLogger } from '@kernel/log/contract'
import type { LocalRuntime } from '@runtime/daemon/desktop'

const log = createLogger('transports')

export interface LocalRuntimeStarter {
  /** The runtime's socket, started when nothing answers. */
  endpoint(): Promise<string>
  /** Starts the runtime ahead of the first dial (app launch). */
  prestart(): void
}

export function createLocalRuntimeStarter(start: () => Promise<LocalRuntime>): LocalRuntimeStarter {
  // One start at a time: every window's dial shares the one in flight.
  let starting: Promise<string> | null = null
  const endpoint = () => starting ??= start().then((local) => {
    local.duplex.close()
    if (local.started) log.info('started the runtime')
    return local.endpoint
  }).finally(() => { starting = null })
  return {
    endpoint,
    prestart() {
      endpoint().catch((err: Error) => log.warn('could not start the runtime: %s', err.message))
    },
  }
}
