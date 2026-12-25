// runtime/power ui: a machine's keep-awake state, live.

import type { MachineProxy } from '@kernel/rpc/contract'
import type { PowerState } from '@runtime/power/contract/capability'
import { followChannel, useLive, useMachine } from '../../kernel/rpc'

const OFF: PowerState = { requested: false, endsAt: null, busy: false, holding: false, canKeepScreenOn: false, lid: null }
// The channel starts with a snapshot, so no separate `get` is needed.
const keepAwake = followChannel((power: MachineProxy['power']) => power.subscribe(undefined, { resume: true }))

/** `state` is what the machine said last; `known` once it said something. */
export function usePower(machine: string) {
  const power = useMachine(machine)?.power ?? null
  const state = useLive(power, keepAwake)
  return { power, state: state ?? OFF, known: state !== null }
}
