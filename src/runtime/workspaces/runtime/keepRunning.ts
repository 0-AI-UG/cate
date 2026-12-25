// What keeps an open workspace going (lifetime) and its machine awake (power).
// Its agents finish what they do, a device in use keeps it, and on a machine
// that never sleeps, a server, it runs until someone stops it. A command in a
// terminal does not: a dev server never finishes, so a client warns before it
// leaves one (`workspaces.whenLeft`).

import type { BusyRegistry } from './busy'

/** A client counts as in use this long after its last action. */
export const IN_USE_MS = 10 * 60_000

export interface KeepRunningClient {
  /** Its app has the person's attention. */
  attentive: boolean
  lastActiveAt: number
  device: { publicKey: string }
}

export interface KeepRunningDeps {
  /** The machine never sleeps. */
  server: boolean
  work: BusyRegistry
  /** Every connected client, as presence knows it. */
  clients: () => readonly KeepRunningClient[]
  now?: () => number
}

export interface KeepRunning {
  now(): boolean
  /** It stays open once that device's clients are gone and its agents are
   *  done. */
  without(device: string): boolean
}

/** A client is in use while it has the person's attention and acted lately. */
export function clientInUse(client: KeepRunningClient, now: number): boolean {
  return client.attentive && now - client.lastActiveAt < IN_USE_MS
}

export function createKeepRunning(deps: KeepRunningDeps): KeepRunning {
  const now = deps.now ?? Date.now
  const stays = (withoutDevice?: string): boolean => {
    const at = now()
    return deps.server || deps.clients().some((client) => client.device.publicKey !== withoutDevice && clientInUse(client, at))
  }
  return { now: () => deps.work.busy(['agents']) || stays(), without: stays }
}
