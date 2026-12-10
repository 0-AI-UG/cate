import { describe, expect, it, vi } from 'vitest'
import type { ByteDuplex } from '@kernel/rpc/contract'
import type { MainPort } from './pipes'
import { serveTransports, type TransportParent } from './transportProcess'
import type { TransportMessage } from './transportProtocol'

function fakePort() {
  const listeners = new Map<string, (event: { data: unknown }) => void>()
  const port = {
    sent: [] as unknown[],
    postMessage: vi.fn((m: unknown) => { port.sent.push(m) }),
    on: vi.fn((event: string, listener: (event: { data: unknown }) => void) => { listeners.set(event, listener); return port }),
    start: vi.fn(),
    close: vi.fn(),
    emit: (data: unknown) => listeners.get('message')?.({ data }),
  }
  return port
}

function fakeMain() {
  let listener: ((event: { data: unknown; ports: MainPort[] }) => void) | null = null
  const sent: TransportMessage[] = []
  const parent: TransportParent = {
    on: (_event, l) => { listener = l },
    postMessage: (m) => { sent.push(m) },
  }
  const send = (data: TransportMessage, ports: MainPort[] = []) => listener?.({ data, ports })
  send.init = () => send({ t: 'init', init: { deviceKeys: { publicKey: new Uint8Array(32), secretKey: new Uint8Array(32) }, deviceName: 'mac' } })
  return { parent, sent, send }
}

const tick = () => new Promise((r) => setTimeout(r, 0))

describe('transport process', () => {
  it('asks main to start a local runtime, dials its socket and relays both ways', async () => {
    const { parent, sent, send } = fakeMain()
    let onData: ((b: Uint8Array) => void) | null = null
    const duplex = { write: vi.fn(), close: vi.fn(), onData: (l: (b: Uint8Array) => void) => { onData = l }, onClose: vi.fn() } as unknown as ByteDuplex
    const dialSocket = vi.fn(async () => duplex)
    serveTransports(parent, { dialSocket })
    send.init()
    const port = fakePort()
    send({ t: 'call', id: 7, method: 'dial', args: [{ kind: 'local', root: '/w', attachOnly: false }] }, [port as unknown as MainPort])
    await tick()
    const ask = sent.find((m) => m.t === 'call')
    expect(ask).toMatchObject({ method: 'startLocal', args: ['/w'] })
    send({ t: 'reply', id: (ask as { id: number }).id, result: '/s.sock' })
    await tick()
    expect(dialSocket).toHaveBeenCalledWith('/s.sock')
    expect(sent).toContainEqual({ t: 'reply', id: 7, result: undefined })
    onData!(new Uint8Array([1, 2]))
    expect(port.sent).toEqual([new Uint8Array([1, 2])])
    port.emit(new Uint8Array([3]))
    expect(duplex.write).toHaveBeenCalledWith(new Uint8Array([3]))
  })

  it('answers a failed dial with its message and closes the port', async () => {
    const { parent, sent, send } = fakeMain()
    serveTransports(parent)
    send.init()
    const port = fakePort()
    send({ t: 'call', id: 1, method: 'dial', args: [{ kind: 'loopbackTcp', port: 0 }] }, [port as unknown as MainPort])
    await tick()
    expect(sent).toContainEqual({ t: 'reply', id: 1, error: 'invalid port 0' })
    expect(port.close).toHaveBeenCalled()
  })
})
