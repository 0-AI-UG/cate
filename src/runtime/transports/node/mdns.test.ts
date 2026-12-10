// mDNS advertisement and discovery by runtimeId. Needs working multicast,
// which CI sandboxes often lack: probe for it first and skip when it is not
// there, rather than faking the network.
//
// The advertisement must never answer for a host name the system's own mDNS
// responder holds (the machine's name): macOS takes such an answer as another
// computer claiming its name, renames itself and shows "the name of this
// computer is already in use on this network". Two checks:
// - everywhere: a stand-in system responder on a private mDNS port probes
//   for the name the machine is given and watches every announcement;
// - on macOS: the real mDNSResponder registers that name (a throwaway one,
//   so the machine's real name is never at stake) and reports the conflict.
// Each first proves on a bare bonjour-service advertiser, which answers for
// the machine's name, that it sees the conflict on this machine; if it does
// not, the network cannot show it and the check is skipped.

import { spawn } from 'node:child_process'
import dgram from 'node:dgram'
import os from 'node:os'
import { Bonjour } from 'bonjour-service'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { advertiseRuntime, advertisedHost, discoverRuntime } from './sameNetwork'

/** Whether multicast sent on `iface` (default: the system's choice) comes
 *  back to this process. */
async function multicastWorks(iface?: string): Promise<boolean> {
  const group = '224.0.0.251'
  const socket = dgram.createSocket({ type: 'udp4', reuseAddr: true })
  try {
    return await new Promise<boolean>((resolve) => {
      const timer = setTimeout(() => resolve(false), 1_000)
      socket.once('error', () => { clearTimeout(timer); resolve(false) })
      socket.on('message', (message) => {
        if (message.toString() === 'cate-probe') { clearTimeout(timer); resolve(true) }
      })
      socket.bind(0, () => {
        try {
          socket.addMembership(group, iface)
          if (iface) socket.setMulticastInterface(iface)
          socket.setMulticastLoopback(true)
          socket.send('cate-probe', socket.address().port, group)
        } catch {
          clearTimeout(timer)
          resolve(false)
        }
      })
    })
  } finally {
    socket.close()
  }
}

// The checks on a private port need no real network: the loopback interface
// does, and is also what works where the network is filtered (macOS Local
// Network privacy drops this process's multicast on Wi-Fi).
const isolated: { interface?: string; bind?: string } | null =
  await multicastWorks('127.0.0.1') ? { interface: '127.0.0.1', bind: '0.0.0.0' }
  : await multicastWorks() ? {}
  : null
const multicast = isolated !== null

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))
const randomId = () => Math.random().toString(36).slice(2, 10)
/** mDNS on a private port: nothing here reaches the real network's responders. */
const privateMdns = () => ({ ...isolated, port: 20_000 + Math.floor(Math.random() * 30_000) })

interface Record { name: string; type: string; data: unknown; ttl?: number }
interface Packet { answers: Record[]; additionals: Record[] }
interface Mdns {
  on(event: 'response', listener: (packet: Packet) => void): void
  query(query: { questions: { name: string; type: string }[]; authorities: Record[] }): void
}
const mdnsOf = (bonjour: Bonjour) => (bonjour as unknown as { server: { mdns: Mdns } }).server.mdns
const sameName = (a: string, b: string) => a.toLowerCase().replace(/\.$/, '') === b.toLowerCase().replace(/\.$/, '')

/** A stand-in for the system's mDNS responder, holding `name`: every
 *  address record another responder announces for it is a claim (a goodbye,
 *  ttl 0, gives it up and is not). */
function standInResponder(mdnsOptions: object, name: string) {
  const bonjour = new Bonjour(mdnsOptions as never, () => {})
  const mdns = mdnsOf(bonjour)
  const claims: Record[] = []
  mdns.on('response', (packet) => {
    for (const record of [...packet.answers, ...packet.additionals]) {
      if ((record.type === 'A' || record.type === 'AAAA') && record.ttl !== 0 && sameName(record.name, name)) claims.push(record)
    }
  })
  return {
    claims,
    /** Probes for the name as a responder does when it (re)starts. */
    async probe() {
      for (let i = 0; i < 3; i++) {
        mdns.query({ questions: [{ name, type: 'ANY' }], authorities: [{ name, type: 'A', ttl: 120, data: '192.0.2.77' }] })
        await sleep(250)
      }
      await sleep(500)
    },
    stop: () => new Promise<void>((resolve) => bonjour.destroy(() => resolve())),
  }
}

/** The machine's name, as bonjour-service reads it, for the duration of a test. */
function machineNamed(name: string) {
  vi.spyOn(os, 'hostname').mockReturnValue(name)
}

afterEach(() => { vi.restoreAllMocks() })

describe.skipIf(!multicast)('mdns', () => {
  it('finds the runtime advertising a runtimeId and ignores others', async () => {
    const mdns = privateMdns()
    const runtimeId = 'mdnstestaaaaaaaa'
    const ad = advertiseRuntime({ runtimeId, port: 45_123, mdns })
    const other = advertiseRuntime({ runtimeId: 'mdnstestbbbbbbbb', port: 45_124, mdns })
    try {
      const found = await discoverRuntime(runtimeId, { timeoutMs: 8_000, mdns })
      expect(found.length).toBeGreaterThan(0)
      expect(found.every((address) => address.endsWith(':45123'))).toBe(true)
      expect(await discoverRuntime('mdnstestcccccccc', { timeoutMs: 1_500, mdns })).toEqual([])
    } finally {
      await ad.stop()
      await other.stop()
    }
  }, 15_000)

  it('never answers for the machine\'s host name', async (ctx) => {
    const mdns = privateMdns()
    const machine = `cate-machine-${randomId()}.local`
    machineNamed(machine)
    const system = standInResponder(mdns, machine)
    try {
      // The trigger: an advertiser on bonjour-service's default host.
      const bare = new Bonjour(mdns as never, () => {})
      bare.publish({ name: `cate-bare-${randomId()}`, type: 'cate', port: 45_200 })
      await sleep(1_500)
      await system.probe()
      await new Promise<void>((resolve) => bare.unpublishAll(() => bare.destroy(() => resolve())))
      if (system.claims.length === 0) ctx.skip()
      system.claims.length = 0

      const runtimeId = `mdns${randomId()}`
      const ad = advertiseRuntime({ runtimeId, port: 45_201, mdns })
      try {
        await sleep(1_500)
        await system.probe()
        expect(system.claims).toEqual([])
        // Its records are still found, under the runtime's own name.
        const found = await discoverRuntime(runtimeId, { timeoutMs: 5_000, mdns })
        expect(found.every((address) => address.endsWith(':45201'))).toBe(true)
        expect(found.length).toBeGreaterThan(0)
      } finally {
        await ad.stop()
      }
    } finally {
      await system.stop()
    }
  }, 30_000)

  it('announces again when the machine\'s addresses change', async () => {
    const mdns = privateMdns()
    const runtimeId = `mdns${randomId()}`
    const host = advertisedHost(runtimeId)
    const real = os.networkInterfaces()
    let address = '192.0.2.10'
    // A made-up interface, last, so mDNS keeps sending on the real ones.
    vi.spyOn(os, 'networkInterfaces').mockImplementation(() => ({
      ...real,
      catetest0: [{ address, netmask: '255.255.255.0', family: 'IPv4', mac: '02:00:00:00:00:01', internal: false, cidr: `${address}/24` }],
    }))
    const watcher = standInResponder(mdns, host)
    const ad = advertiseRuntime({ runtimeId, port: 45_202, mdns })
    try {
      await vi.waitFor(() => expect(watcher.claims.map((r) => r.data)).toContain('192.0.2.10'), { timeout: 5_000 })
      address = '192.0.2.11'
      await vi.waitFor(() => expect(watcher.claims.map((r) => r.data)).toContain('192.0.2.11'), { timeout: 12_000, interval: 250 })
    } finally {
      await ad.stop()
      await watcher.stop()
    }
  }, 25_000)
})

/** Registers `host` with the real mDNSResponder (`dns-sd -P`, a proxy host
 *  record at a documentation address) and reports how its probe ended. */
function registerWithMdnsResponder(host: string): Promise<'registered' | 'conflict' | 'timeout'> {
  return new Promise((resolve) => {
    const child = spawn('dns-sd', ['-P', 'CateProbe', '_cateprobe._tcp', 'local', '9', host, '192.0.2.77'])
    let out = ''
    const finish = (result: 'registered' | 'conflict' | 'timeout') => {
      clearTimeout(timer)
      child.kill()
      resolve(result)
    }
    const timer = setTimeout(() => finish('timeout'), 8_000)
    child.stdout.on('data', (chunk: Buffer) => {
      out += chunk.toString()
      const line = out.split('\n').find((l) => l.includes(`record ${host}`))
      if (line?.includes('Name in use')) finish('conflict')
      else if (line?.includes('registered and active')) finish('registered')
    })
    child.on('error', () => finish('timeout'))
  })
}

const darwin = process.platform === 'darwin'

describe.skipIf(!darwin)('mdns on macOS', () => {
  it('never makes mDNSResponder give up the machine\'s host name', async (ctx) => {
    // The trigger, on the real network: an advertiser on bonjour-service's
    // default host answers mDNSResponder's probe for that name.
    const bareHost = `cate-machine-${randomId()}.local`
    machineNamed(bareHost)
    const bare = new Bonjour({}, () => {})
    bare.publish({ name: `cate-bare-${randomId()}`, type: 'cate', port: 45_210 })
    await sleep(1_500)
    const control = await registerWithMdnsResponder(bareHost)
    await new Promise<void>((resolve) => bare.unpublishAll(() => bare.destroy(() => resolve())))
    // No conflict here: this process cannot reach the network (macOS Local
    // Network privacy, a sandbox), so nothing below could show one either.
    if (control !== 'conflict') ctx.skip()

    const machine = `cate-machine-${randomId()}.local`
    machineNamed(machine)
    const ad = advertiseRuntime({ runtimeId: `mdns${randomId()}`, port: 45_211 })
    try {
      await sleep(1_500)
      expect(await registerWithMdnsResponder(machine)).toBe('registered')
    } finally {
      await ad.stop()
    }
  }, 30_000)
})
