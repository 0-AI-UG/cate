import { EventEmitter } from 'node:events'
import { beforeEach, expect, it, vi } from 'vitest'
import type { TransportInit, TransportMessage } from './transportProtocol'

class FakeProcess extends EventEmitter {
  /** Answers every call, as the transport process would. */
  postMessage = vi.fn((message: TransportMessage) => {
    if (message.t === 'call') queueMicrotask(() => this.emit('message', { t: 'reply', id: message.id, result: undefined }))
  })
}
const forked = vi.hoisted(() => [] as unknown[])
vi.mock('electron', () => ({
  utilityProcess: { fork: () => { const proc = new FakeProcess(); forked.push(proc); return proc } },
  MessageChannelMain: class { port1 = { close() {} }; port2 = { close() {} } },
}))

import { createTransportHost } from './transportHost'

const host = () => createTransportHost({ entry: '/t.js', init: () => ({ deviceName: 'mac' }) as TransportInit, services: {} as never })
const target = { kind: 'local', root: '/w', attachOnly: false } as const

beforeEach(() => { forked.length = 0 })

it('dials through the process started at launch', async () => {
  const transports = host()
  transports.start()
  expect(forked).toHaveLength(1)
  await transports.dial(target)
  expect(forked).toHaveLength(1)
})

it('starts the process again for the next dial after it exited', async () => {
  const transports = host()
  transports.start()
  ;(forked[0] as FakeProcess).emit('exit', 1)
  await transports.dial(target)
  expect(forked).toHaveLength(2)
})
