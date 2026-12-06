// Where a listed workspace belongs (architecture 12.5): with the projects in
// use, or with those not available. One rule every shell shows; the
// machine's running workspaces the list does not show are `BackgroundRuntimes`.
//
// A workspace is in use while it is connected, while it connects, and for a
// short while after a dropped connection (sleep, a network change, an app
// update), so a blip does not move it. Everything else (never connected this
// session, stopped, refused, a runtime of another version, no connection at
// all) is not available, with its reason in `connectionStatus`.

import type { ConnectionState } from '@client/connections'

/** How long a dropped connection stays in use before it counts as not available. */
export const RECONNECT_GRACE_MS = 60_000

export type WorkspacePlacement = 'projects' | 'unavailable'

/** The placement of a listed workspace whose connection is in `state`
 *  (null: no connection on this client). */
export function workspacePlacement(state: ConnectionState | null, now: number = Date.now()): WorkspacePlacement {
  if (!state) return 'unavailable'
  switch (state.kind) {
    // Closed: being closed, it leaves the list in a moment.
    case 'connected':
    case 'connecting':
    case 'closed':
      return 'projects'
    case 'offline':
      return state.lastSeen !== null && now - state.lastSeen < RECONNECT_GRACE_MS ? 'projects' : 'unavailable'
    default:
      return 'unavailable'
  }
}

/** When the placement changes by time alone (a dropped connection running out
 *  of grace); null when only a state change moves it. */
export function placementChangesAt(state: ConnectionState | null, now: number = Date.now()): number | null {
  if (state?.kind !== 'offline' || state.lastSeen === null) return null
  const at = state.lastSeen + RECONNECT_GRACE_MS
  return at > now ? at : null
}

/** A dropped connection still in its grace: shown as reconnecting. */
export function isReconnecting(state: ConnectionState | null, now: number = Date.now()): boolean {
  return state?.kind === 'offline' && workspacePlacement(state, now) === 'projects'
}
