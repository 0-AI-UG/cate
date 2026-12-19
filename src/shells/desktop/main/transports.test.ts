// The transport process's local, machine and loopback TCP dials (12.3). The
// network side is the portable dialer's, tested in runtime/transports.

import http from 'node:http'
import type { AddressInfo } from 'node:net'
import { describe, expect, it, vi } from 'vitest'
import type { ByteDuplex } from '@kernel/rpc/contract'
import type { Machine } from '@runtime/daemon/contract'
import { NotInstalledError } from '@runtime/daemon/desktop'
import { createShellTransportHost, dialLoopbackTcp, type ShellTransportDeps } from './transports'

describe('shell transports: loopback TCP', () => {
  it('connects to a port on this machine', async () => {
    const server = http.createServer((_req, res) => res.end('hi'))
    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve))
    const duplex = await dialLoopbackTcp((server.address() as AddressInfo).port)
    const text = await new Promise<string>((resolve) => {
      let out = ''
      duplex.onData((bytes) => { out += Buffer.from(bytes).toString() })
      duplex.onClose(() => resolve(out))
      duplex.write(Buffer.from('GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n'))
    })
    expect(text).toMatch(/200 OK[\s\S]*hi$/)
    await new Promise((resolve) => server.close(resolve))
    await expect(dialLoopbackTcp(0)).rejects.toThrow('invalid port')
  })
})

describe('shell transports: local and machine dials', () => {
  const duplex = { close: vi.fn() } as unknown as ByteDuplex

  it('dials the socket main started', async () => {
    const startLocal = vi.fn(async () => '/data/r/runtime.sock')
    const dialSocket = vi.fn(async () => duplex)
    const host = createShellTransportHost({ startLocal, dialSocket } as unknown as ShellTransportDeps)
    await expect(host.dial({ kind: 'local', root: '/w', attachOnly: false })).resolves.toBe(duplex)
    expect(startLocal).toHaveBeenCalledWith('/w')
    expect(dialSocket).toHaveBeenCalledWith('/data/r/runtime.sock')
  })

  it('asks main to install on a machine that has no runtime, then dials again', async () => {
    const machine: Machine = { kind: 'wsl', distro: 'Ubuntu' }
    const dialBridge = vi.fn()
      .mockRejectedValueOnce(new NotInstalledError(machine))
      .mockResolvedValueOnce(duplex)
    const ensureMachineRuntime = vi.fn(async () => {})
    const host = createShellTransportHost({ build: 'b1', dialBridge, ensureMachineRuntime } as unknown as ShellTransportDeps)
    await expect(host.dial({ kind: 'machine', machine, root: '/w' })).resolves.toBe(duplex)
    expect(ensureMachineRuntime).toHaveBeenCalledWith(machine)
    expect(dialBridge).toHaveBeenCalledTimes(2)
  })
  it('dials a machine once at a time, so its password is asked once, while another machine is not held up', async () => {
    const box: Machine = { kind: 'ssh', target: { destination: 'u@box' } }
    const dialed: string[] = []
    let signIn!: () => void
    const signedIn = new Promise<void>((resolve) => { signIn = resolve })
    const dialBridge = vi.fn(async (machine: Machine, root: string) => {
      dialed.push(root)
      if (machine.kind === 'ssh') await signedIn
      return duplex
    })
    const host = createShellTransportHost({ build: 'b1', dialBridge } as unknown as ShellTransportDeps)
    const first = host.dial({ kind: 'machine', machine: box, root: '/a' })
    const second = host.dial({ kind: 'machine', machine: box, root: '/b' })
    await host.dial({ kind: 'machine', machine: { kind: 'wsl', distro: 'Ubuntu' }, root: '/c' })
    expect([...dialed].sort()).toEqual(['/a', '/c'])
    signIn()
    await Promise.all([first, second])
    expect(dialed).toContain('/b')
  })
})
