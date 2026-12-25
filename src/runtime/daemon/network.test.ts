// A real daemon with network access: pairing over the LAN WebSocket from the
// QR payload and from a typed code, runtime.json endpoints, and the
// `runtimeNetwork` setting turning the listener on and off.

import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import fs from 'node:fs'
import path from 'node:path'
import { linkOver } from '@kernel/rpc/contract'
import { RpcClient, createCapabilityProxy } from '@kernel/rpc/client'
import { createLogger, installLogSink } from '@kernel/log/contract'
import { createMemoryDeviceStore } from '@kernel/state/contract'
import { settingsCapability } from '@kernel/settings/contract'
import { encodePublicKey, fingerprint, generateKeyPair, type MessagePortLike } from '@runtime/security/contract'
import { decodePairingUri, pairingCapability, parsePairingCode } from '@runtime/pairing/contract'
import { KnownRuntimes, pairWithRuntime, type PairTarget } from '@runtime/pairing/client'
import { readRuntimeInfo } from '@runtime/data/node'
import { workspacesCapability } from '@runtime/workspaces/contract'
import { workspaceCapability } from '@workspace/lifecycle/contract'
import { dialSameNetwork, openSecureConnection } from '@runtime/transports/client'
import { dialLocal, nodeWebSocketFactory } from '@runtime/transports/node'
import { RUNTIME_VERSION, runtimeCapability } from './contract'
import { serveMachine, type Daemon } from './entry'
import { seedMachineSettings } from '../../test/machineSettings'

let tmp: string
let cateHome: string
const daemons: Daemon[] = []
const clients: RpcClient[] = []

beforeEach(() => {
  installLogSink(() => {})
  tmp = fs.mkdtempSync('/tmp/cate-n-')
  cateHome = path.join(tmp, 'h')
})

afterEach(async () => {
  for (const client of clients.splice(0)) client.close()
  for (const d of daemons.splice(0)) await d.stop({ kind: 'signal' })
  installLogSink(null)
  fs.rmSync(tmp, { recursive: true, force: true })
})

async function start(network?: 'sameNetwork') {
  if (network) seedMachineSettings(cateHome, { runtimeNetwork: network })
  const result = await serveMachine({
    cateHome,
    log: createLogger('test'),
    lan: { host: '127.0.0.1', port: 0, advertise: false, addresses: (port) => [`127.0.0.1:${port}`] },
  })
  if (result.kind !== 'serving') throw new Error('expected to serve')
  daemons.push(result.daemon)
  return result.daemon
}

function client(identity: ConstructorParameters<typeof RpcClient>[0]['identity']) {
  const c = new RpcClient({ version: RUNTIME_VERSION, identity, helloTimeoutMs: 3_000 })
  clients.push(c)
  return c
}

async function local(daemon: Daemon) {
  const c = client({ client: { clientId: 'desk', device: { name: 'desk', publicKey: '' }, features: [] } })
  await c.attach(linkOver(await dialLocal(daemon.endpoint), 'stream').machine)
  return c
}

function device(name: string) {
  const keys = generateKeyPair()
  return {
    keys,
    name,
    pins: new KnownRuntimes(createMemoryDeviceStore()),
    rpc: () => client({ client: { clientId: name, device: { name, publicKey: encodePublicKey(keys.publicKey) }, features: [] } }),
  }
}

type Device = ReturnType<typeof device>

/** Pairs with the code, then connects by key, as the app does. */
async function join(dev: Device, target: PairTarget, dial: () => Promise<MessagePortLike>) {
  await pairWithRuntime(await dial(), { deviceKeys: dev.keys, deviceName: dev.name, target, pins: dev.pins })
  return openSecureConnection(await dial(), { deviceKeys: dev.keys, machineId: target.machineId, pins: dev.pins })
}

describe.skipIf(process.platform === 'win32')('daemon network access', () => {
  it('pairs a device from the QR payload and serves runtime.info over the network', async () => {
    const daemon = await start('sameNetwork')
    const info = await readRuntimeInfo(daemon.cateHome)
    expect(info?.endpoints.sameNetwork?.addresses).toHaveLength(1)

    const desk = await local(daemon)
    const created = await createCapabilityProxy(desk, pairingCapability).createSecret({ mode: 'sameNetwork', acknowledged: true })
    const payload = decodePairingUri(created.uri)
    expect(payload).toMatchObject({ machineId: daemon.machineId, mode: 'sameNetwork', addresses: info!.endpoints.sameNetwork!.addresses })

    const phone = device('phone')
    const { link } = await join(phone, payload, () =>
      dialSameNetwork({ machineId: payload.machineId, addresses: payload.addresses, webSocket: nodeWebSocketFactory }))
    const rpc = phone.rpc()
    await rpc.attach(link.machine)
    const runtimeInfo = await createCapabilityProxy(rpc, runtimeCapability).info()
    expect(runtimeInfo.machineId).toBe(daemon.machineId)
    expect(runtimeInfo.clients.map((c) => c.device.name).sort()).toEqual(['desk', 'phone'])
    const paired = await createCapabilityProxy(desk, pairingCapability).list()
    expect(paired).toMatchObject([{ name: 'phone', fingerprint: fingerprint(phone.keys.publicKey) }])
  })

  it('pairs from a typed code, reconnects by key, and a revoke drops it', async () => {
    const daemon = await start('sameNetwork')
    const desk = await local(daemon)
    const pairingApi = createCapabilityProxy(desk, pairingCapability)
    const typed = parsePairingCode((await pairingApi.createSecret({ mode: 'sameNetwork', acknowledged: true })).code)
    // mDNS: the runtime answers under its network id.
    const discover = async (machineId: string) =>
      daemon.machineId === machineId ? (await readRuntimeInfo(daemon.cateHome))!.endpoints.sameNetwork!.addresses : []

    const laptop = device('laptop')
    const again = await join(laptop, typed, () => dialSameNetwork({ machineId: typed.machineId, discover, webSocket: nodeWebSocketFactory }))
    const rpc = laptop.rpc()
    await rpc.attach(again.link.machine)
    expect((await createCapabilityProxy(rpc, runtimeCapability).info()).machineId).toBe(daemon.machineId)

    const dropped = new Promise<void>((resolve) => rpc.onStateChange((s) => { if (s === 'disconnected') resolve() }))
    const [record] = await pairingApi.list()
    expect(record.lastSeen).toBeGreaterThanOrEqual(record.addedAt)
    await pairingApi.revoke({ deviceKey: record.publicKey })
    await dropped

    // Coming back with the removed key, the client is told it was refused.
    const removed = await openSecureConnection(
      await dialSameNetwork({ machineId: typed.machineId, discover, webSocket: nodeWebSocketFactory }),
      { deviceKeys: laptop.keys, machineId: typed.machineId, pins: laptop.pins },
    )
    const refused = laptop.rpc()
    await expect(refused.attach(removed.link.machine)).rejects.toThrow(/not paired/)
    expect(refused.state).toBe('refused')
  })

  it('one paired device opens two workspaces over one connection, and removing it drops the link', async () => {
    const daemon = await start('sameNetwork')
    const desk = await local(daemon)
    const pairingApi = createCapabilityProxy(desk, pairingCapability)
    const payload = decodePairingUri((await pairingApi.createSecret({ mode: 'sameNetwork', acknowledged: true })).uri)
    const phone = device('phone')
    const { link } = await join(phone, payload, () =>
      dialSameNetwork({ machineId: payload.machineId, addresses: payload.addresses, webSocket: nodeWebSocketFactory }))
    const machine = phone.rpc()
    await machine.attach(link.machine)
    const opened: RpcClient[] = []
    for (const name of ['one', 'two']) {
      const root = path.join(tmp, name)
      fs.mkdirSync(root)
      const { id } = await createCapabilityProxy(machine, workspacesCapability).add({ root })
      const rpc = phone.rpc()
      await rpc.attach(link.open(id))
      expect((await createCapabilityProxy(rpc, workspaceCapability).info()).name).toBe(name)
      opened.push(rpc)
    }
    expect(daemon.rpc.connections()).toHaveLength(2)
    expect(daemon.workspaces.openCount()).toBe(2)

    const dropped = [machine, ...opened].map((rpc) =>
      new Promise<void>((resolve) => rpc.onStateChange((s) => { if (s === 'disconnected') resolve() })))
    await pairingApi.revoke({ deviceKey: encodePublicKey(phone.keys.publicKey) })
    await Promise.all(dropped)
  })

  it('follows the runtimeNetwork setting', async () => {
    const daemon = await start()
    expect((await readRuntimeInfo(daemon.cateHome))?.endpoints.sameNetwork).toBeUndefined()
    const desk = await local(daemon)
    const settings = createCapabilityProxy(desk, settingsCapability)

    await settings.set({ key: 'runtimeNetwork', value: 'sameNetwork' })
    await daemon.network.settled()
    const addresses = daemon.network.addresses()
    expect(addresses).toHaveLength(1)
    await expect.poll(async () => (await readRuntimeInfo(daemon.cateHome))?.endpoints.sameNetwork?.addresses).toEqual(addresses)

    const phone = device('phone')
    const payload = decodePairingUri((await createCapabilityProxy(desk, pairingCapability).createSecret({ mode: 'sameNetwork', acknowledged: true })).uri)
    const { link } = await join(phone, payload, () =>
      dialSameNetwork({ machineId: daemon.machineId, addresses: payload.addresses, webSocket: nodeWebSocketFactory }))
    const rpc = phone.rpc()
    await rpc.attach(link.machine)
    const dropped = new Promise<void>((resolve) => rpc.onStateChange((s) => { if (s === 'disconnected') resolve() }))

    await settings.set({ key: 'runtimeNetwork', value: 'off' })
    await dropped
    await daemon.network.settled()
    expect(daemon.network.addresses()).toEqual([])
    await expect(dialSameNetwork({ machineId: daemon.machineId, addresses, webSocket: nodeWebSocketFactory, timeoutMs: 1_000 }))
      .rejects.toThrow()
    await expect.poll(async () => (await readRuntimeInfo(daemon.cateHome))?.endpoints.sameNetwork).toBeUndefined()
  })
})
