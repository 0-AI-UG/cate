// What keeps an open workspace going (lifetime) and its machine awake (power).
// Its agents finish what they do, and a device in use keeps it. A program in a
// terminal keeps it only on a machine that never sleeps, a server: elsewhere a
// dev server, which never finishes, would hold it for good, so a client warns
// before it leaves one (`workspaces.whenLeft`).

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
  /** A program runs in a terminal; an agent waiting at its prompt is one. */
  programs: () => boolean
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
    return (deps.server && deps.programs()) || deps.clients().some((client) => client.device.publicKey !== withoutDevice && clientInUse(client, at))
  }
  return { now: () => deps.work.busy(['agents']) || stays(), without: stays }
}
