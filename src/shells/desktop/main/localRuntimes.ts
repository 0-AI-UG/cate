// Starting this machine's workspace runtimes: main installs the runtime and
// spawns daemons (architecture 15); the transport process connects to the
// socket it hands back.

import { createLogger } from '@kernel/log/contract'
import type { LocalRuntime } from '@runtime/daemon/desktop'

const log = createLogger('transports')

export interface LocalRuntimeStarter {
  /** The socket of the workspace's runtime, started when nothing answers. */
  endpoint(root: string): Promise<string>
  /** Starts the workspace's runtime ahead of the first dial (app launch). */
  prestart(root: string): void
}

export function createLocalRuntimeStarter(start: (root: string) => Promise<LocalRuntime>): LocalRuntimeStarter {
  // One start per root at a time: a dial that finds one in flight waits for
  // it, then finds the runtime it started instead of spawning another. A
  // failed start fails its waiters too.
  const starting = new Map<string, Promise<LocalRuntime>>()
  async function startOnce(root: string): Promise<LocalRuntime> {
    const pending = starting.get(root)
    if (pending) await pending
    const run = start(root)
    starting.set(root, run)
    try {
      const local = await run
      local.duplex.close()
      if (local.started) log.info('started runtime %s for %s', local.runtimeId, local.root)
      return local
    } finally {
      if (starting.get(root) === run) starting.delete(root)
    }
  }
  return {
    endpoint: async (root) => (await startOnce(root)).endpoint,
    prestart(root) {
      startOnce(root).catch((err: Error) => log.warn('could not start the runtime for %s: %s', root, err.message))
    },
  }
}
