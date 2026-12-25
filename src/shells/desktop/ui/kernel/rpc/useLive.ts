import { useEffect, useState } from 'react'
import { mirrorChannel, subscribeRuntimes } from '@kernel/rpc/client'
import type { ChannelEvent, Subscription } from '@kernel/rpc/contract'

export interface Followed {
  /** Starts over what ended for good; does nothing while it still runs. */
  reopen(): void
  dispose(): void
}

/** Follows something of a computer: starts, and calls `say` with each new
 *  value, null once it ended. */
export type Follow<A, T> = (api: A, say: (value: T | null) => void) => Followed

/** What `follow` said about `api` last; null until it said something and once
 *  it ended. What ended while the computer refused this client or ran another
 *  version starts again when it is back. Another computer's value never shows
 *  as this one's. `follow` must stay the same function. */
export function useLive<A extends object, T>(api: A | null, follow: Follow<A, T>): T | null {
  const [said, setSaid] = useState<{ api: A; value: T | null } | null>(null)
  useEffect(() => {
    if (!api) return
    const followed = follow(api, (value) => setSaid({ api, value }))
    const off = subscribeRuntimes(() => followed.reopen())
    return () => { off(); followed.dispose() }
  }, [api, follow])
  return api !== null && said?.api === api ? said.value : null
}

/** Follows a snapshot channel. */
export function followChannel<A, S, C = Partial<S>>(
  open: (api: A) => Subscription<ChannelEvent<S, C>, unknown>,
  apply?: (snapshot: S, change: C) => S,
): Follow<A, S> {
  return (api, say) => {
    const mirror = mirrorChannel<S, C>(() => open(api), apply)
    mirror.subscribe((state) => say(state?.snapshot ?? null))
    return mirror
  }
}

/** Follows a stream whose every event is the whole value. */
export function followStream<A, T>(open: (api: A) => Subscription<T, unknown>): Follow<A, T> {
  return (api, say) => {
    let current: Subscription<T, unknown> | null = null
    const start = () => {
      const next = current = open(api)
      next.onEvent((value) => { if (current === next) say(value) })
      const ended = () => {
        if (current !== next) return
        current = null
        say(null)
      }
      next.done.then(ended, ended)
    }
    start()
    return {
      reopen() { if (!current) start() },
      dispose() {
        const last = current
        current = null
        last?.cancel()
      },
    }
  }
}
