// Same network from Node: the `ws` WebSocket for the desktop shell and mDNS
// (`_cate._tcp`, runtimeId in the TXT record) for advertising and discovery.

import os from 'node:os'
import { Bonjour, type Service } from 'bonjour-service'
import WebSocket from 'ws'
import {
  formatAddress,
  isPrivateAddress,
  MDNS_RUNTIME_ID_KEY,
  MDNS_SERVICE_TYPE,
  NETWORK_MAX_MESSAGE,
  type SameNetworkProblem,
  type WebSocketFactory,
  type WebSocketLike,
} from '../contract'

/** Node's `ws` as the client core's WebSocket. */
export const nodeWebSocketFactory: WebSocketFactory = (url) =>
  new WebSocket(url, { maxPayload: NETWORK_MAX_MESSAGE }) as unknown as WebSocketLike

/** This machine's LAN addresses: private, non-internal IPv4, or private IPv6
 *  (not link-local) when there is no IPv4. Public addresses are left out, as
 *  the listener serves no one there; a machine with none (a cloud VM) has
 *  none. Few addresses keep the pairing QR code small. */
export function lanAddresses(port: number, interfaces: NodeJS.Dict<os.NetworkInterfaceInfo[]> = os.networkInterfaces()): string[] {
  const v4: string[] = []
  const v6: string[] = []
  for (const entries of Object.values(interfaces)) {
    for (const entry of entries ?? []) {
      if (entry.internal || !isPrivateAddress(entry.address)) continue
      if (entry.family === 'IPv4') v4.push(formatAddress(entry.address, port))
      else if (!entry.address.toLowerCase().startsWith('fe80')) v6.push(formatAddress(entry.address, port))
    }
  }
  return v4.length > 0 ? v4 : v6
}

/** Whether devices can reach this machine on the same network, judged from
 *  its interfaces. A public IPv4 address wins over private ones: those are
 *  then usually a VM's or a container's bridge, not the network the devices
 *  are on. */
export function sameNetworkProblem(interfaces: NodeJS.Dict<os.NetworkInterfaceInfo[]> = os.networkInterfaces()): SameNetworkProblem | null {
  const entries = Object.values(interfaces).flatMap((list) => list ?? [])
  if (entries.some((entry) => !entry.internal && entry.family === 'IPv4' && !isPrivateAddress(entry.address))) return 'publicNetwork'
  return lanAddresses(0, interfaces).length === 0 ? 'noPrivateAddress' : null
}

export interface Advertisement {
  stop(): Promise<void>
}

/** Where mDNS runs (multicast-dns options). Tests use another port, away
 *  from the real network, and may keep it on the loopback interface. */
export interface MdnsOptions {
  port?: number
  /** Interface address to join and send on. */
  interface?: string
  /** Address to bind; with `interface` set, multicast needs '0.0.0.0'. */
  bind?: string
}

/** The host name the advertisement's address records live under. It is the
 *  runtime's own: the machine's name (`os.hostname()`, bonjour-service's
 *  default) belongs to the system responder, and answering for it makes
 *  macOS think another computer took it, rename itself and say so. */
export function advertisedHost(runtimeId: string): string {
  return `cate-${runtimeId}.local`
}

/** How often the advertisement checks for changed addresses. */
const ADDRESS_CHECK_MS = 5_000

/** The addresses the advertisement's records carry (bonjour-service's choice:
 *  every non-internal interface). */
function advertisedAddresses(): string {
  return Object.values(os.networkInterfaces())
    .flatMap((entries) => entries ?? [])
    .filter((entry) => !entry.internal && entry.mac !== '00:00:00:00:00:00')
    .map((entry) => entry.address)
    .sort()
    .join(',')
}

export function advertiseRuntime(options: { runtimeId: string; port: number; mdns?: MdnsOptions; onError?: (error: Error) => void }): Advertisement {
  const bonjour = new Bonjour({ ...options.mdns }, (error: Error) => options.onError?.(error))
  const service = bonjour.publish({
    name: `cate-${options.runtimeId}`,
    host: advertisedHost(options.runtimeId),
    type: MDNS_SERVICE_TYPE,
    port: options.port,
    txt: { [MDNS_RUNTIME_ID_KEY]: options.runtimeId },
  })
  service.on('error', (error: Error) => options.onError?.(error))
  // The records carry the addresses of the moment they were made: after a
  // network change (another Wi-Fi, a VPN) they are announced again, so
  // devices that look the runtime up find where it is now.
  let addresses = advertisedAddresses()
  const check = setInterval(() => {
    const now = advertisedAddresses()
    if (now === addresses) return
    addresses = now
    service.stop(() => service.start())
  }, ADDRESS_CHECK_MS)
  check.unref()
  return {
    stop: () => new Promise<void>((resolve) => {
      clearInterval(check)
      bonjour.unpublishAll(() => bonjour.destroy(() => resolve()))
    }),
  }
}

export interface DiscoverOptions {
  timeoutMs?: number
  signal?: AbortSignal
  mdns?: MdnsOptions
}

/** Addresses of the runtime advertising `runtimeId`, or [] when none answers
 *  in time. Resolves on the first answer. */
export function discoverRuntime(runtimeId: string, options: DiscoverOptions = {}): Promise<string[]> {
  return new Promise((resolve) => {
    // An mDNS failure (no multicast, the port refused) finds nothing; left
    // unhandled, bonjour-service would throw it in the caller's process.
    const bonjour = new Bonjour({ ...options.mdns }, () => finish([]))
    let done = false
    const finish = (addresses: string[]) => {
      if (done) return
      done = true
      clearTimeout(timer)
      options.signal?.removeEventListener('abort', onAbort)
      browser.stop()
      bonjour.destroy()
      resolve(addresses)
    }
    const onAbort = () => finish([])
    const onUp = (service: Service) => {
      const txt = (service.txt ?? {}) as Record<string, unknown>
      if (String(txt[MDNS_RUNTIME_ID_KEY] ?? '') !== runtimeId) return
      const addresses = (service.addresses ?? []).map((host) => formatAddress(host, service.port))
      if (addresses.length > 0) finish(addresses)
    }
    const browser = bonjour.find({ type: MDNS_SERVICE_TYPE }, onUp)
    const timer = setTimeout(() => finish([]), options.timeoutMs ?? 3_000)
    options.signal?.addEventListener('abort', onAbort)
  })
}
