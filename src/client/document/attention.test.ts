import { afterEach, describe, expect, it } from 'vitest'
import { isClientAttentive, onClientAttention, setClientAttentive } from './attention'

afterEach(() => setClientAttentive(true))

describe('client attention', () => {
  it('is attentive until the shell says otherwise, and tells listeners of each change once', () => {
    expect(isClientAttentive()).toBe(true)
    const seen: boolean[] = []
    const stop = onClientAttention(() => seen.push(isClientAttentive()))
    setClientAttentive(false)
    setClientAttentive(false)
    setClientAttentive(true)
    stop()
    setClientAttentive(false)
    expect(seen).toEqual([false, true])
  })
})
