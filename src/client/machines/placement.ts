// Where a listed workspace belongs: with those running, with those not open,
// or with those of a machine that cannot say. One rule every shell shows.
//
// Its machine says whether it runs, whoever opened it. Until the machine says
// so, and for a short while after a dropped connection (sleep, a network
// change, an app update), this client's own connection decides, so a blip
// does not move it. Once the machine is out of reach, whether the workspace
// runs there is unknown, never "not open". Why one is not reachable is
// `connectionStatus`.

import type { ConnectionState } from '@client/connections'
import type { ClientMachine } from './machineList'

/** How long a dropped connection counts as running. */
export const RECONNECT_GRACE_MS = 60_000

export type WorkspacePlacement = 'running' | 'notOpen' | 'unknown'

/** The placement of a listed workspace: `open` on its `machine`, with this
 *  client's connection to it in `state` (null: none). */
export function workspacePlacement(
  open: boolean,
  state: ConnectionState | null,
  machine: Pick<ClientMachine, 'live' | 'state'>,
  now: number = Date.now(),
): WorkspacePlacement {
  if (open) return 'running'
  const closed = machine.live || isArriving(machine.state, now) ? 'notOpen' : 'unknown'
  if (!state) return closed
  switch (state.kind) {
    // Closed: being closed, it leaves the list in a moment.
    case 'connected':
    case 'connecting':
    case 'closed':
      return 'running'
    case 'offline':
      return isReconnecting(state, now) ? 'running' : closed
    default:
      return closed
  }
}

/** The machine is about to send its list: nothing moves until then. */
function isArriving(state: ConnectionState | null, now: number): boolean {
  return state?.kind === 'connecting' || state?.kind === 'connected' || isReconnecting(state, now)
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
  return state?.kind === 'offline' && state.lastSeen !== null && now - state.lastSeen < RECONNECT_GRACE_MS
}
