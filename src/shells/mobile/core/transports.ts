// `ShellTransports` on a phone: paired computers only, dialed from the page
// with the web view's WebSocket and RTCPeerConnection, mDNS through the
// bridge.

import type { ShellTransports } from '@client/connections'
import type { KeyPair } from '@runtime/security/contract'
import { createNetworkDialer } from '@runtime/transports/client'
import type { PeerConnectionFactory, WebSocketFactory } from '@runtime/transports/contract'
import type { MobileBridge } from '../contract'

const webSocket: WebSocketFactory = (url) => new WebSocket(url) as never
const createPeer: PeerConnectionFactory = (config) => new RTCPeerConnection(config) as never

export interface MobileTransportDeps {
  bridge: MobileBridge
  deviceKeys: KeyPair
  deviceName: string
}

export function createMobileShellTransports(deps: MobileTransportDeps): ShellTransports {
  const network = createNetworkDialer({
    deviceKeys: () => deps.deviceKeys,
    deviceName: () => deps.deviceName,
    webSocket,
    discover: (machineId, signal) => signal.aborted
      ? Promise.resolve([])
      : deps.bridge('mdns.discover', { machineId, timeoutMs: 3_000 }),
    createPeer: () => createPeer,
  })
  return {
    dialNetwork: (target) => network.dialNetwork(target),
    pair: (link) => network.pair({ link }),
  }
}
