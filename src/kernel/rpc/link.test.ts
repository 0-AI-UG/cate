import { describe, expect, it, vi } from 'vitest'
import {
  ConnectionClosedError,
  RpcError,
  defineCapability,
  encodeFrame,
  encodeLengthPrefixed,
  linkOver,
  method,
  stream,
  type Frame,
  type FramePort,
  type PortEnd,
} from './contract'
import { RpcClient, createCapabilityProxy } from './client'
import { RpcServer, type StreamSink } from './runtime'
import { createLifecycleBus } from '@kernel/lifecycle/contract'
import { duplexPair } from '../../test/duplexPair'

type Closed = [reason?: string, end?: PortEnd]

function setup(accept?: (workspaceId: string, channel: FramePort) => void) {
  const [a, b] = duplexPair()
  const opened: Array<{ workspaceId: string; channel: FramePort }> = []
  const runtime = linkOver(a, 'stream', accept ?? ((workspaceId, channel) => { opened.push({ workspaceId, channel }) }))
  const client = linkOver(b, 'stream')
  return { runtime, client, opened }
}

const closing = (port: FramePort) => new Promise<Closed>((resolve) => port.onClose((...args) => resolve(args)))
const cancel = (id: number): Frame => ({ kind: 'msg', msg: { t: 'cancel', id } })
const settle = () => new Promise<void>((resolve) => setTimeout(resolve, 0))

describe('link', () => {
  it('has the machine channel at once and carries each channel apart', async () => {
    const { runtime, client, opened } = setup()
    const machine: Frame[] = []
    runtime.machine.onFrame((frame) => machine.push(frame))
    client.machine.send(cancel(1))
    client.open('a').send(cancel(2))
    client.open('b').send(cancel(3))
    await settle()
    expect(machine).toEqual([cancel(1)])
    expect(opened.map((o) => o.workspaceId)).toEqual(['a', 'b'])
    // Frames wait for a workspace that is still opening.
    const first: Frame[] = []
    opened[0].channel.onFrame((frame) => first.push(frame))
    expect(first).toEqual([cancel(2)])
  })

  it('tells a channel closed on purpose from a dropped connection', async () => {
    const { client, opened } = setup()
    const a = client.open('a')
    client.open('b')
    await settle()
    const left = closing(opened[0].channel)
    const dropped = closing(opened[1].channel)
    a.close('done')
    await expect(left).resolves.toEqual(['done', {}])
    client.close('gone')
    await expect(dropped).resolves.toEqual(['gone', undefined])
  })

  it('leaves every workspace on purpose when the client leaves the machine', async () => {
    const { runtime, client, opened } = setup()
    client.open('a')
    await settle()
    const workspace = closing(opened[0].channel)
    const machine = closing(runtime.machine)
    client.machine.close('quit')
    await expect(workspace).resolves.toEqual(['quit', {}])
    await expect(machine).resolves.toEqual(['quit', {}])
  })

  it('leaves on purpose also over a pipe that says it closed before its close returns', async () => {
    const [pipe, other] = duplexPair()
    let pipeClosed: (reason?: string) => void = () => {}
    const runtime = linkOver({ ...pipe, onClose: (listener) => { pipeClosed = listener }, close: (reason) => { pipeClosed(reason) } }, 'message')
    const client = linkOver(other, 'message')
    const machine = closing(runtime.machine)
    client.machine.close('quit')
    await expect(machine).resolves.toEqual(['quit', {}])
  })

  it('answers a workspace it cannot serve with the error, and the link stays', async () => {
    const { client, opened, runtime } = setup((workspaceId, channel) => {
      if (workspaceId === 'nope') channel.close(undefined, new RpcError('gone', 'no such workspace'))
      else opened.push({ workspaceId, channel })
    })
    const rpc = new RpcClient({ version: '1', identity: { caller: { token: 't' } } })
    const attached = rpc.attach(client.open('nope'))
    await expect(attached).rejects.toMatchObject({ code: 'gone', message: 'no such workspace' })
    expect(rpc.state).toBe('refused')
    await expect(rpc.call('x', 'y', {})).rejects.toMatchObject({ code: 'gone' })

    const got: Frame[] = []
    runtime.machine.onFrame((frame) => got.push(frame))
    client.machine.send(cancel(1))
    client.open('a')
    await settle()
    expect(got).toEqual([cancel(1)])
    expect(opened).toHaveLength(1)
  })

  it('refuses channels from the runtime, and a channel number used before', async () => {
    const { runtime, client } = setup()
    await expect(closing(runtime.open('x'))).resolves.toMatchObject([undefined, { error: { code: 'rejected' } }])
    client.open('a')

    const [a, b] = duplexPair()
    const accepted: string[] = []
    linkOver(a, 'message', (id) => accepted.push(id))
    b.write(encodeFrame(2, { kind: 'msg', msg: { t: 'open', workspaceId: 'a' } }))
    b.write(encodeFrame(2, { kind: 'msg', msg: { t: 'close' } }))
    b.write(encodeFrame(2, { kind: 'msg', msg: { t: 'open', workspaceId: 'b' } }))
    // A frame of a channel nobody opened is nobody's.
    b.write(encodeFrame(9, cancel(1)))
    await settle()
    expect(accepted).toEqual(['a'])
  })

  it('closes on a malformed frame', () => {
    let onData: (bytes: Uint8Array) => void = () => {}
    let closedWith: string | undefined
    const link = linkOver({
      write: () => {},
      onData: (listener) => { onData = listener },
      onClose: () => {},
      close: (reason) => { closedWith = reason },
    }, 'stream')
    const received: Frame[] = []
    let closed = false
    link.machine.onFrame((frame) => received.push(frame))
    link.onClose(() => { closed = true })
    onData(encodeLengthPrefixed(0, cancel(1)))
    onData(new Uint8Array([0, 0, 0, 5, 0, 0, 0, 0, 7]))
    expect(received).toEqual([cancel(1)])
    expect(closed).toBe(true)
    expect(closedWith).toMatch(/Unknown frame type/)
  })

  it('does not let a heavy byte stream of one channel block another', async () => {
    const cap = defineCapability('flow', {
      methods: { ping: method<void, string>() },
      streams: { flood: stream<void, never>({ bytes: true }) },
    })
    let sent = 0
    const serve = () => {
      const rpc = new RpcServer({ version: '1', lifecycle: createLifecycleBus(), window: { high: 4096, low: 2048 } })
      rpc.register(cap, {
        ping: () => 'pong',
        flood: async (_params: void, sink: StreamSink<never, void>) => {
          while (!sink.ended) {
            sent += 1024
            if (!sink.bytes(new Uint8Array(1024))) await sink.drain()
          }
        },
      })
      return rpc
    }
    const servers = new Map([['busy', serve()], ['calm', serve()]])
    const { client } = setup((workspaceId, channel) => servers.get(workspaceId)!.serve(channel))
    const connect = async (workspaceId: string) => {
      const rpc = new RpcClient({ version: '1', identity: { client: { clientId: 'c', device: { name: 'd', publicKey: 'k' }, features: [] } } })
      await rpc.attach(client.open(workspaceId))
      return createCapabilityProxy(rpc, cap)
    }
    const busy = await connect('busy')
    const calm = await connect('calm')
    // Nobody acknowledges: the stream stops at its own window.
    const flood = busy.flood(undefined, { manualAck: true })
    await vi.waitFor(() => expect(sent).toBeGreaterThan(4096))
    const stalled = sent
    for (let i = 0; i < 20; i++) await expect(calm.ping()).resolves.toBe('pong')
    expect(sent).toBe(stalled)
    // While it is acknowledged and runs on, calls elsewhere are still answered.
    flood.onBytes((bytes) => flood.ack(bytes.length))
    flood.ack(stalled)
    for (let i = 0; i < 20; i++) await expect(calm.ping()).resolves.toBe('pong')
    expect(sent).toBeGreaterThan(stalled)
    flood.cancel()
  })

  it('a write its pipe refuses ends the link and never throws at the sender, who may have others to reach', async () => {
    const [pipe] = duplexPair()
    const link = linkOver({ ...pipe, write: () => { throw new Error('websocket closed') } }, 'message')
    const dropped = closing(link.machine)
    expect(() => link.machine.send(cancel(1))).not.toThrow()
    await expect(dropped).resolves.toEqual(['websocket closed', undefined])
  })

  it('fails what waits on a channel when the link is gone', async () => {
    const { client } = setup()
    client.close('lost')
    const rpc = new RpcClient({ version: '1', identity: { caller: { token: 't' } } })
    await expect(rpc.attach(client.open('a'))).rejects.toBeInstanceOf(ConnectionClosedError)
  })
})
