// The `power` host capability: keep the runtime's machine
// awake. A person can ask for it for a while or until turned off; the runtime
// also holds it on its own while a `keepRunningWhile` trigger holds.

import { channelStream, defineCapability, method } from '@kernel/rpc/contract'

export const KEEP_AWAKE_DURATIONS = [30, 60, 300] as const

/** Minutes, `null` for until turned off, `false` to turn the request off. */
export type KeepAwakeDuration = (typeof KEEP_AWAKE_DURATIONS)[number] | null | false

export function isKeepAwakeDuration(value: unknown): value is KeepAwakeDuration {
  return value === null || value === false || (KEEP_AWAKE_DURATIONS as readonly unknown[]).includes(value)
}

/** Whether the machine runs on with its lid closed. `asking`: its password
 *  prompt shows. `left`: a restart cut a request off, and the machine still
 *  does not sleep. */
export type LidState = 'off' | 'asking' | 'on' | 'left'

export interface PowerState {
  /** Someone asked to keep the machine awake. */
  requested: boolean
  /** Unix ms when the request lapses; null while unlimited or off. */
  endsAt: number | null
  /** A `keepRunningWhile` trigger holds (work runs, a client is in use), so
   *  the runtime holds the machine awake on its own. */
  busy: boolean
  /** The platform helper is holding the machine awake right now. */
  holding: boolean
  /** This machine can also keep its screen on (the `keepScreenOn` setting). */
  canKeepScreenOn: boolean
  /** Null on a machine without a lid, or that cannot run with it closed. */
  lid: LidState | null
}

export const powerCapability = defineCapability('power', {
  methods: {
    get: method<void, PowerState>(),
    set: method<{ duration: KeepAwakeDuration }, PowerState>({ mutates: true }),
    /** Keeps the machine running with its lid closed, for as long as the
     *  keep-awake request lasts (it starts one when there is none). A Mac asks
     *  for a password on its screen, and this answers after it. */
    setLid: method<{ on: boolean }, PowerState>({ mutates: true }),
  },
  streams: {
    subscribe: channelStream<void, PowerState>(),
  },
})

declare module '@kernel/rpc/contract' {
  interface MachineCapabilityRegistry {
    power: typeof powerCapability
  }
}
