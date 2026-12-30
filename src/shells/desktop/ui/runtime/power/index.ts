// runtime/power ui: a machine's keep-awake state, live. One per machine,
// shared by every workspace on it and kept while none shows it, so switching
// workspaces never starts from an unknown state.

import { useCallback, useSyncExternalStore } from 'react'
import { subscribeProxies, tryMachineFor } from '@kernel/rpc/client'
import type { MachineProxy } from '@kernel/rpc/contract'
import type { PowerState } from '@runtime/power/contract/capability'
import { followChannel, useMachine } from '../../kernel/rpc'

type Power = MachineProxy['power']
interface Live { state: PowerState | null; listeners: Set<() => void> }

const OFF: PowerState = { requested: false, endsAt: null, busy: false, holding: false, canKeepScreenOn: false, lid: null }
// The channel starts with a snapshot, so no separate `get` is needed.
const keepAwake = followChannel((power: Power) => power.subscribe(undefined, { resume: true }))
const followed = new Map<Power, Live>()

/** Follows the machine until this client no longer knows it. */
function follow(machine: string, power: Power): Live {
  const known = followed.get(power)
  if (known) return known
  const live: Live = { state: null, listeners: new Set() }
  followed.set(power, live)
  const channel = keepAwake(power, (state) => {
    live.state = state
    for (const listener of [...live.listeners]) listener()
  })
  const off = subscribeProxies(() => {
    if (tryMachineFor(machine)?.power === power) { channel.reopen(); return }
    off()
    followed.delete(power)
    channel.dispose()
  })
  return live
}

/** `state` is what the machine said last; `known` once it said something. */
export function usePower(machine: string) {
  const power = useMachine(machine)?.power ?? null
  const subscribe = useCallback((listener: () => void) => {
    if (!power) return () => {}
    const { listeners } = follow(machine, power)
    listeners.add(listener)
    return () => { listeners.delete(listener) }
  }, [machine, power])
  const state = useSyncExternalStore(subscribe, () => (power && followed.get(power)?.state) ?? null)
  return { power, state: state ?? OFF, known: state !== null }
}
