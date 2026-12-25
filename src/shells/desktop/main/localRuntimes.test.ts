import { describe, expect, it, vi } from 'vitest'
import type { ByteDuplex } from '@kernel/rpc/contract'
import type { LocalRuntime } from '@runtime/daemon/desktop'
import { createLocalRuntimeStarter } from './localRuntimes'

describe('local runtime starter', () => {
  it('starts the runtime once for every dial that waits for it', async () => {
    let finish!: () => void
    const close = vi.fn()
    const local: LocalRuntime = { endpoint: '/s', duplex: { close } as unknown as ByteDuplex, started: true }
    const start = vi.fn(() => new Promise<LocalRuntime>((resolve) => { finish = () => resolve(local) }))
    const starter = createLocalRuntimeStarter(start)

    starter.prestart()
    const dials = [starter.endpoint(), starter.endpoint()]
    expect(start).toHaveBeenCalledOnce()
    finish()
    expect(await Promise.all(dials)).toEqual(['/s', '/s'])
    expect(close).toHaveBeenCalledOnce()

    // A later dial looks again: the runtime may have stopped since.
    const later = starter.endpoint()
    expect(start).toHaveBeenCalledTimes(2)
    finish()
    await later
  })

  it('a failed start fails the dials waiting on it, and the next dial tries again', async () => {
    let fail!: (error: Error) => void
    const start = vi.fn(() => new Promise<LocalRuntime>((_resolve, reject) => { fail = reject }))
    const starter = createLocalRuntimeStarter(start)
    const dials = Promise.allSettled([starter.endpoint(), starter.endpoint(), starter.endpoint()])
    fail(new Error('no node'))
    expect((await dials).map((result) => result.status)).toEqual(['rejected', 'rejected', 'rejected'])
    expect(start).toHaveBeenCalledOnce()
    starter.prestart()
    expect(start).toHaveBeenCalledTimes(2)
  })
})
