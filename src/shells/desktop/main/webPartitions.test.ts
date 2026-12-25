import { describe, expect, it, vi } from 'vitest'
import type { ByteDuplex } from '@kernel/rpc/contract'
import { createWebPartitions, type LoopbackDialer } from './webPartitions'
import type { LoopbackProxyOptions } from './loopbackProxy'

const MACHINE = 'qrstuvwxyzabcdef'
const WORKSPACE = 'abcdefghijklmnop'
const PARTITION = `persist:ws-${MACHINE}-${WORKSPACE}`
const workspace = (reachesClientNetwork: boolean) => ({ machineId: MACHINE, workspaceId: WORKSPACE, reachesClientNetwork })

function setup() {
  const setProxy = vi.fn(async (_config: Electron.ProxyConfig) => {})
  const closeAllConnections = vi.fn(async () => {})
  let upstream: string | undefined
  let proxyOptions: LoopbackProxyOptions | null = null
  const close = vi.fn(async () => {})
  const partitions = createWebPartitions({
    session: () => ({ setProxy, closeAllConnections }),
    upstream: () => upstream,
    startProxy: async (options) => {
      proxyOptions = options
      return { port: 41234, close }
    },
  })
  return {
    partitions, setProxy, close, closeAllConnections,
    setUpstream: (value: string | undefined) => { upstream = value },
    hasProxy: () => proxyOptions !== null,
    dialLoopback: (port: number) => proxyOptions!.dialLoopback(port),
    reachesClientNetwork: () => proxyOptions!.reachesClientNetwork(),
  }
}

const dialer = (id: number, dial: LoopbackDialer['dial'], destroyed = false): LoopbackDialer => ({ id, isDestroyed: () => destroyed, dial })

describe('web partitions', () => {
  it('restores closed proxies and their live dialers when an update installer fails', async () => {
    const { partitions, setProxy, close, dialLoopback, closeAllConnections } = setup()
    const pipe = {} as ByteDuplex
    const live = vi.fn(async () => pipe)
    await partitions.partitionFor(workspace(false), dialer(1, live))
    await partitions.close()
    expect(close).toHaveBeenCalledOnce()
    expect(partitions.isPrepared(PARTITION)).toBe(false)
    expect(partitions.credentialsFor('127.0.0.1', 41234)).toBeNull()
    await partitions.refresh()
    expect(setProxy).toHaveBeenCalledTimes(2)
    expect(closeAllConnections).toHaveBeenCalledOnce()
    expect(partitions.isPrepared(PARTITION)).toBe(true)
    expect(partitions.credentialsFor('127.0.0.1', 41234)).toBe(partitions.credentials)
    expect(await dialLoopback(3000)).toBe(pipe)
    expect(live).toHaveBeenCalledWith(PARTITION, 3000)
  })

  it('lets the proxy reach this machine\'s network only while every connection to the workspace does', async () => {
    const { partitions, reachesClientNetwork } = setup()
    await partitions.partitionFor(workspace(true), dialer(1, vi.fn()))
    await partitions.partitionFor(workspace(false), dialer(2, vi.fn()))
    expect(reachesClientNetwork()).toBe(false)
    await partitions.partitionFor(workspace(true), dialer(3, vi.fn()))
    expect(reachesClientNetwork()).toBe(false)
  })

  it('routes the workspace partition through its proxy, loopback included', async () => {
    const { partitions, setProxy } = setup()
    expect(partitions.isPrepared(PARTITION)).toBe(false)
    expect(await partitions.partitionFor(workspace(false), dialer(1, vi.fn()))).toBe(PARTITION)
    expect(setProxy).toHaveBeenCalledWith({ mode: 'fixed_servers', proxyRules: 'http://127.0.0.1:41234', proxyBypassRules: '<-loopback>' })
    expect(partitions.isPrepared(PARTITION)).toBe(true)
    await partitions.partitionFor(workspace(true), dialer(2, vi.fn()))
    expect(setProxy).toHaveBeenCalledTimes(1)
    await expect(partitions.partitionFor({ ...workspace(true), machineId: '../etc' }, dialer(1, vi.fn()))).rejects.toThrow('invalid workspace')
  })

  it('answers the proxy challenge only for its own proxies', async () => {
    const { partitions } = setup()
    await partitions.partitionFor(workspace(false), dialer(1, vi.fn()))
    expect(partitions.credentialsFor('127.0.0.1', 41234)).toBe(partitions.credentials)
    expect(partitions.credentialsFor('127.0.0.1', 8080)).toBeNull()
    expect(partitions.credentialsFor('proxy.corp', 41234)).toBeNull()
  })

  it('dials loopback through a live window serving the workspace', async () => {
    const { partitions, dialLoopback } = setup()
    const pipe = {} as ByteDuplex
    const gone = vi.fn()
    const live = vi.fn(async () => pipe)
    await partitions.partitionFor(workspace(false), dialer(1, gone, true))
    await partitions.partitionFor(workspace(false), dialer(2, live))
    expect(await dialLoopback(3000)).toBe(pipe)
    expect(live).toHaveBeenCalledWith(PARTITION, 3000)
    expect(gone).not.toHaveBeenCalled()
    partitions.releaseDialer(2)
    await expect(dialLoopback(3000)).rejects.toThrow('no window is connected')
  })

  it('leaves networking to Chromium when the connection permits this machine\'s network', async () => {
    const { partitions, setProxy, hasProxy } = setup()
    await partitions.partitionFor(workspace(true), dialer(1, vi.fn()))
    expect(setProxy).toHaveBeenCalledExactlyOnceWith({ mode: 'system' })
    expect(hasProxy()).toBe(false)
    expect(partitions.isPrepared(PARTITION)).toBe(true)
  })

  it('switches to protected routing and closes native sockets on a policy downgrade', async () => {
    const { partitions, setProxy, closeAllConnections } = setup()
    await partitions.partitionFor(workspace(true), dialer(1, vi.fn()))
    await partitions.partitionFor(workspace(false), dialer(2, vi.fn()))
    expect(setProxy.mock.calls.map(([config]) => config)).toEqual([
      { mode: 'system' },
      { mode: 'fixed_servers', proxyRules: 'http://127.0.0.1:41234', proxyBypassRules: '<-loopback>' },
    ])
    expect(closeAllConnections).toHaveBeenCalledOnce()
  })

  it('applies changed native proxy settings without restarting a workspace', async () => {
    const { partitions, setProxy, closeAllConnections, setUpstream } = setup()
    await partitions.partitionFor(workspace(true), dialer(1, vi.fn()))
    setUpstream('http://user:secret@proxy.corp:8080;bypass=*.internal')
    await partitions.refresh()
    expect(setProxy).toHaveBeenLastCalledWith({
      mode: 'fixed_servers', proxyRules: 'http://proxy.corp:8080', proxyBypassRules: '*.internal',
    })
    expect(partitions.credentialsFor('proxy.corp', 8080)).toEqual({ username: 'user', password: 'secret' })
    expect(partitions.credentialsFor('elsewhere', 8080)).toBeNull()
    setUpstream(undefined)
    await partitions.refresh()
    expect(setProxy).toHaveBeenLastCalledWith({ mode: 'system' })
    expect(partitions.credentialsFor('proxy.corp', 8080)).toBeNull()
    expect(closeAllConnections).toHaveBeenCalledTimes(2)
  })

  it('serializes concurrent preparation so a restrictive policy wins', async () => {
    const { partitions, setProxy } = setup()
    await Promise.all([
      partitions.partitionFor(workspace(true), dialer(1, vi.fn())),
      partitions.partitionFor(workspace(false), dialer(2, vi.fn())),
    ])
    expect(setProxy).toHaveBeenCalledExactlyOnceWith({
      mode: 'fixed_servers', proxyRules: 'http://127.0.0.1:41234', proxyBypassRules: '<-loopback>',
    })
  })

  it('does not mark an in-flight native setup ready after a stricter policy arrives', async () => {
    const { partitions, setProxy, closeAllConnections } = setup()
    let entered!: () => void
    const applying = new Promise<void>((resolve) => { entered = resolve })
    let finish!: () => void
    setProxy.mockImplementationOnce(async () => {
      entered()
      await new Promise<void>((resolve) => { finish = resolve })
    })
    const first = partitions.partitionFor(workspace(true), dialer(1, vi.fn()))
    await applying
    const second = partitions.partitionFor(workspace(false), dialer(2, vi.fn()))
    finish()
    await first
    expect(setProxy).toHaveBeenLastCalledWith({
      mode: 'fixed_servers', proxyRules: 'http://127.0.0.1:41234', proxyBypassRules: '<-loopback>',
    })
    expect(closeAllConnections).toHaveBeenCalledOnce()
    await second
  })

  it('can restore the previous setting after a failed reconfiguration', async () => {
    const { partitions, setProxy, setUpstream } = setup()
    await partitions.partitionFor(workspace(true), dialer(1, vi.fn()))
    setUpstream('http://proxy.corp:8080')
    setProxy.mockRejectedValueOnce(new Error('proxy configuration failed'))
    await expect(partitions.refresh()).rejects.toThrow('proxy configuration failed')
    expect(partitions.isPrepared(PARTITION)).toBe(false)
    setUpstream(undefined)
    await partitions.refresh()
    expect(partitions.isPrepared(PARTITION)).toBe(true)
    expect(setProxy).toHaveBeenLastCalledWith({ mode: 'system' })
  })

  it('keeps the same folder on two machines apart', async () => {
    const { partitions } = setup()
    const other = await partitions.partitionFor({ ...workspace(true), machineId: 'aaaabbbbccccdddd' }, dialer(1, vi.fn()))
    expect(other).not.toBe(await partitions.partitionFor(workspace(true), dialer(1, vi.fn())))
  })
})
