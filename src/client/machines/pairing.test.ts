import { describe, expect, it } from 'vitest'
import { createMemoryPortPair, encodePublicKey, fingerprint, generateKeyPair, networkIdOf } from '@runtime/security/contract'
import { acceptPeer } from '@runtime/security/runtime'
import { PairingService, type DevicesFile, type DevicesStore } from '@runtime/pairing/runtime'
import { pairWithRuntime } from '@runtime/pairing/client'
import { decodePairingUri, isPairingLink, parsePairingCode } from '@runtime/pairing/contract'
import { pairingEndpoints, type NetworkTarget } from '@runtime/transports/contract'
import { pairErrorMessage, pairingMachineId, pairMachine } from './pairing'

const KEYS = generateKeyPair()
const MACHINE_ID = networkIdOf(KEYS.publicKey)

function memoryStore(): DevicesStore {
  let value: DevicesFile = { devices: [] }
  return { get: () => value, update: (fn) => { value = fn(value) }, subscribe: () => () => {} }
}

function setup() {
  const service = new PairingService({ runtimePublicKey: KEYS.publicKey, store: memoryStore(), addresses: () => ['192.168.1.4:4100'] })
  const added: NetworkTarget[] = []
  const machines = { addPaired: async (target: NetworkTarget) => { added.push(target); return `paired:${target.machineId}` } }
  const deviceKeys = generateKeyPair()
  const dialed: string[] = []
  // A shell without a privileged process pairs in place over a raw port.
  const pairAs = (keys: typeof deviceKeys) => async (link: string): Promise<NetworkTarget> => {
    dialed.push(link)
    const target = isPairingLink(link) ? decodePairingUri(link) : { ...parsePairingCode(link), addresses: [], mode: undefined }
    const [a, b] = createMemoryPortPair()
    void acceptPeer(b, { runtimeKeys: KEYS }).then((channel) => service.admit(channel)).catch(() => {})
    const publicKey = await pairWithRuntime(a, { deviceKeys: keys, deviceName: 'Test phone', target })
    return { machineId: target.machineId, endpoints: pairingEndpoints(target.addresses, target.mode), publicKey: encodePublicKey(publicKey) }
  }
  return { service, machines, added, pair: pairAs(deviceKeys), pairAs, deviceKeys, dialed }
}

const failure = (promise: Promise<unknown>) => promise.then(() => null, (err: unknown) => pairErrorMessage(err))

describe('pairingMachineId', () => {
  it('reads a link, and a typed code in any case and spacing', () => {
    const { service } = setup()
    expect(pairingMachineId(service.createSecret('sameNetwork').uri)).toBe(MACHINE_ID)
    const { code } = service.createSecret('cateConnect')
    expect(pairingMachineId(`  ${code.toUpperCase().replace(/-/g, ' ')} `)).toBe(MACHINE_ID)
  })
})

describe('pairMachine', () => {
  it('pairs and adds the machine with its key and where it is', async () => {
    const { service, machines, added, pair, deviceKeys, dialed } = setup()
    const { uri } = service.createSecret('sameNetwork')
    expect(await pairMachine(` ${uri} `, { pair, machines })).toBe(`paired:${MACHINE_ID}`)
    expect(added).toEqual([{ machineId: MACHINE_ID, endpoints: [{ kind: 'lan', address: '192.168.1.4', port: 4100 }], publicKey: encodePublicKey(KEYS.publicKey) }])
    expect(dialed).toEqual([uri])
    expect(service.list().map((d) => d.fingerprint)).toEqual([fingerprint(deviceKeys.publicKey)])
  })

  it('refuses garbage with a readable message, before any dial', async () => {
    const { machines, pair, dialed } = setup()
    expect(await failure(pairMachine('hello', { pair, machines }))).toBe('That is not a Cate pairing code.')
    expect(dialed).toEqual([])
  })

  it('fails on a used code and says so', async () => {
    const { service, machines, pair, pairAs } = setup()
    const { code } = service.createSecret('sameNetwork')
    await pairMachine(code, { pair, machines })
    expect(await failure(pairMachine(code, { pair: pairAs(generateKeyPair()), machines }))).toMatch(/refused/)
  })

  it('refuses an answer from another machine', async () => {
    const { service, machines, added } = setup()
    const { code } = service.createSecret('sameNetwork')
    const other = async () => ({ machineId: 'qrstuvwxyzabcdef', endpoints: [], publicKey: encodePublicKey(KEYS.publicKey) })
    expect(await failure(pairMachine(code, { pair: other, machines }))).toMatch(/not the one in the code/)
    expect(added).toEqual([])
  })
})
