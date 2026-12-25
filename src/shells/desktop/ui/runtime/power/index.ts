// runtime/power ui: a machine's keep-awake state, live.

import { useEffect, useState } from 'react'
import { mirrorChannel } from '@kernel/rpc/client'
import type { PowerState } from '@runtime/power/contract/capability'
import { useMachine } from '../../kernel/rpc'

const OFF: PowerState = { requested: false, endsAt: null, busy: false, holding: false, canKeepScreenOn: false, lid: null }

/** `state` is what the machine said last; `known` once it said something. */
export function usePower(machine: string) {
  const power = useMachine(machine)?.power ?? null
  // With who said it: another machine's state never shows as this one's.
  const [said, setSaid] = useState<{ power: typeof power; state: PowerState } | null>(null)
  useEffect(() => {
    if (!power) return
    // The channel starts with a snapshot, so no separate `get` is needed.
    const mirror = mirrorChannel<PowerState>(() => power.subscribe())
    const stop = mirror.subscribe((channel) => {
      if (channel) setSaid({ power, state: channel.snapshot })
    })
    return () => { stop(); mirror.dispose() }
  }, [power])
  const known = power !== null && said?.power === power
  return { power, state: known ? said!.state : OFF, known }
}
