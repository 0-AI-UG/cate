import { describe, expect, it } from 'vitest'
import { createLifecycleBus, type ClientConnection } from './contract'

const client: ClientConnection = { connectionId: 1, clientId: 'c', device: { name: 'd', publicKey: 'f' }, features: [] }

describe('lifecycle bus', () => {
  it('delivers events and isolates failing listeners', () => {
    const errors: unknown[] = []
    const bus = createLifecycleBus((err) => errors.push(err))
    const seen: string[] = []
    bus.onClientConnected(() => { throw new Error('boom') })
    const off = bus.onClientConnected((c) => seen.push(`up:${c.clientId}`))
    bus.onClientGone((c, onPurpose) => seen.push(`down:${c.clientId}:${onPurpose}`))
    bus.emitClientConnected(client)
    off()
    bus.emitClientConnected(client)
    bus.emitClientGone(client, true)
    expect(seen).toEqual(['up:c', 'down:c:true'])
    expect(errors).toHaveLength(2)
  })
})
