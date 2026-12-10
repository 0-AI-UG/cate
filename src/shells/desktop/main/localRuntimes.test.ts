import { describe, expect, it, vi } from 'vitest'
import type { ByteDuplex } from '@kernel/rpc/contract'
import type { LocalRuntime } from '@runtime/daemon/desktop'
import { createLocalRuntimeStarter } from './localRuntimes'

describe('local runtime starter', () => {
  it('starts a root once at a time: a second dial waits, then connects', async () => {
    const events: string[] = []
    let finishFirst!: () => void
    let starts = 0
    const startLocal = (root: string): Promise<LocalRuntime> => {
      const n = starts++
      events.push(`start ${n}`)
      const local = { runtimeId: 'r', root, endpoint: '/s', duplex: { close: () => events.push(`close ${n}`) } as unknown as ByteDuplex, started: n === 0 }
      if (n > 0) return Promise.resolve(local)
      return new Promise((resolve) => { finishFirst = () => { events.push('started 0'); resolve(local) } })
    }
    const starter = createLocalRuntimeStarter(startLocal)

    starter.prestart('/w')
    const dial = starter.endpoint('/w')
    await new Promise((r) => setTimeout(r, 10))
    expect(events).toEqual(['start 0'])
    finishFirst()
    await dial
    expect(events).toEqual(['start 0', 'started 0', 'close 0', 'start 1', 'close 1'])
  })

  it('a failed start fails the dials waiting on it; none of them starts again', async () => {
    let fail!: (error: Error) => void
    const startLocal = vi.fn((): Promise<LocalRuntime> => (startLocal.mock.calls.length > 1
      ? Promise.reject(new Error('started again'))
      : new Promise((_resolve, reject) => { fail = reject })))
    const starter = createLocalRuntimeStarter(startLocal)
    const dials = [starter.endpoint('/w'), starter.endpoint('/w'), starter.endpoint('/w')]
    await new Promise((r) => setTimeout(r, 10))
    fail(new Error('no node'))
    const results = await Promise.allSettled(dials)
    expect(results.map((result) => result.status)).toEqual(['rejected', 'rejected', 'rejected'])
    expect(startLocal).toHaveBeenCalledTimes(1)
  })
})
