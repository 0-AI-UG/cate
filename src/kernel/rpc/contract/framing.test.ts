import { describe, expect, it } from 'vitest'
import {
  FramingError,
  LengthPrefixedReader,
  decodeFrame,
  encodeFrame,
  encodeLengthPrefixed,
  type ChannelFrame,
} from './framing'
import type { Frame } from './messages'

const frames: Frame[] = [
  { kind: 'msg', msg: { t: 'hello', version: '2.0.0', compatibilityVersion: 1, client: { clientId: 'c1', device: { name: 'mac', publicKey: 'ab' }, features: ['webview'] } } },
  { kind: 'msg', msg: { t: 'req', id: 7, cap: 'file', method: 'read', params: { path: '/tmp/ü' }, opId: 'c1:3' } },
  { kind: 'msg', msg: { t: 'res', id: 7, error: { code: 'gone', message: 'gone' } } },
  { kind: 'msg', msg: { t: 'ack', stream: 9, bytes: 4096 } },
  { kind: 'bytes', streamId: 0xfffffffe, bytes: new Uint8Array([0, 1, 2, 255]) },
  { kind: 'bytes', streamId: 3, bytes: new Uint8Array(0) },
]

const onChannels: ChannelFrame[] = frames.map((frame, i) => ({ channel: i === 1 ? 0xffffffff : i, frame }))
const wireOf = (list: ChannelFrame[]) => concatAll(list.map(({ channel, frame }) => encodeLengthPrefixed(channel, frame)))

describe('frame codec', () => {
  it('round-trips messages and chunks one frame per message', () => {
    for (const { channel, frame } of onChannels) expect(decodeFrame(encodeFrame(channel, frame))).toEqual({ channel, frame })
  })

  it('round-trips length-prefixed frames split at every byte', () => {
    const wire = wireOf(onChannels)
    const reader = new LengthPrefixedReader()
    const out: ChannelFrame[] = []
    for (let i = 0; i < wire.length; i++) out.push(...reader.push(wire.subarray(i, i + 1)))
    expect(out).toEqual(onChannels)
    expect(reader.pending).toBe(0)
  })

  it('assembles a large frame split across many chunks', () => {
    const big: ChannelFrame = { channel: 2, frame: { kind: 'bytes', streamId: 3, bytes: new Uint8Array(300_000).map((_, i) => i % 251) } }
    const wire = wireOf([big, ...onChannels])
    const reader = new LengthPrefixedReader()
    const out: ChannelFrame[] = []
    for (let i = 0; i < wire.length; i += 65_536) out.push(...reader.push(wire.subarray(i, i + 65_536)))
    expect(out).toEqual([big, ...onChannels])
    expect(reader.pending).toBe(0)
  })

  it('decodes several frames from one chunk', () => {
    const reader = new LengthPrefixedReader()
    expect(reader.push(wireOf(onChannels))).toEqual(onChannels)
  })

  it('rejects malformed and oversized frames', () => {
    expect(() => decodeFrame(new Uint8Array([]))).toThrow(FramingError)
    expect(() => decodeFrame(new Uint8Array([0, 0, 0, 0, 9]))).toThrow(FramingError)
    expect(() => decodeFrame(new Uint8Array([0, 0, 0, 0, 0, 123]))).toThrow(FramingError)
    expect(() => decodeFrame(new Uint8Array([0, 0, 0, 0, 0, ...new TextEncoder().encode('{"t":"nope"}')]))).toThrow(FramingError)
    expect(() => new LengthPrefixedReader(10).push(new Uint8Array([0, 0, 0, 11]))).toThrow(FramingError)
  })
})

function concatAll(parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0))
  let offset = 0
  for (const p of parts) { out.set(p, offset); offset += p.length }
  return out
}
