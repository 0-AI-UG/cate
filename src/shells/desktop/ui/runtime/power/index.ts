// runtime/power ui: a machine's keep-awake state, live.

import { useEffect, useState } from 'react'
import { mirrorChannel } from '@kernel/rpc/client'
import type { PowerState } from '@runtime/power/contract/capability'
import { useMachine } from '../../kernel/rpc'

const OFF: PowerState = { requested: false, endsAt: null, busy: false, holding: false, canKeepScreenOn: false, lid: null }

/** `state` is what the machine said last; `known` once it said something. */
export function usePower(machine: string) {
  const power = useMachine(machine)?.power ?? null
  const [state, setState] = useState<PowerState>(OFF)
  const [known, setKnown] = useState(false)
  useEffect(() => {
    if (!power) {
      setKnown(false)
      return
    }
    // The channel starts with a snapshot, so no separate `get` is needed.
    const mirror = mirrorChannel<PowerState>(() => power.subscribe())
    const stop = mirror.subscribe((channel) => {
      if (!channel) return
      setState(channel.snapshot)
      setKnown(true)
    })
    return () => { stop(); mirror.dispose() }
  }, [power])
  return { power, state, known }
}
