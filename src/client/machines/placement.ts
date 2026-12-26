// Whether a listed workspace can be reached, or belongs to a machine that
// cannot say. One rule every shell shows. Whether it runs is the runtime's
// business: selecting it opens it.
//
// While its machine answers, all of them can. After a dropped connection
// (sleep, a network change, an app update) nothing changes for a short while,
// so a blip moves no row. Why one is not reachable is `connectionStatus`.

import type { ConnectionState } from '@client/connections'
import type { ClientMachine } from './machineList'

/** How long a dropped connection counts as reachable. */
export const RECONNECT_GRACE_MS = 60_000

/** Whether a listed workspace can be reached: `open` on its `machine`, with
 *  this client's connection to it in `state` (null: none). */
export function workspaceReachable(
  open: boolean,
  state: ConnectionState | null,
  machine: Pick<ClientMachine, 'live' | 'state'>,
  now: number = Date.now(),
): boolean {
  if (open || machine.live || isArriving(machine.state, now)) return true
  // Closed: being closed, it leaves the list in a moment.
  return state?.kind === 'closed' || isArriving(state, now)
}

/** Connected, or about to be: nothing moves until then. */
function isArriving(state: ConnectionState | null, now: number): boolean {
  return state?.kind === 'connecting' || state?.kind === 'connected' || isReconnecting(state, now)
}

/** When that changes by time alone (a dropped connection running out
 *  of grace); null when only a state change moves it. */
export function placementChangesAt(state: ConnectionState | null, now: number = Date.now()): number | null {
  if (state?.kind !== 'offline' || state.lastSeen === null) return null
  const at = state.lastSeen + RECONNECT_GRACE_MS
  return at > now ? at : null
}

/** A dropped connection still in its grace: shown as reconnecting. */
export function isReconnecting(state: ConnectionState | null, now: number = Date.now()): boolean {
  return state?.kind === 'offline' && state.lastSeen !== null && now - state.lastSeen < RECONNECT_GRACE_MS
}
