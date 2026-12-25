// Opens the secure channel to a paired runtime on a network connection and
// hands back the link in it: the pinned key checked, then the `connect`
// opening, then the protocol. Pairing opens with `pair` instead
// (`pairWithRuntime`).

import type { Link } from '@kernel/rpc/contract'
import { connectToRuntime, type RuntimePins } from '../../security/client'
import type { KeyPair, MessagePortLike, SecureChannel } from '../../security/contract'
import { encodeOpening } from '../../pairing/contract'
import { secureLink } from '../contract'

export interface SecureConnectOptions {
  deviceKeys: KeyPair
  machineId: string
  pins: RuntimePins
  timeoutMs?: number
}

export interface SecureConnection {
  channel: SecureChannel
  /** Every hello in it must carry this device's key. */
  link: Link
}

export async function openSecureConnection(port: MessagePortLike, options: SecureConnectOptions): Promise<SecureConnection> {
  const channel = await connectToRuntime(port, {
    deviceKeys: options.deviceKeys,
    machineId: options.machineId,
    pins: options.pins,
    handshakeTimeoutMs: options.timeoutMs,
  })
  channel.send(encodeOpening({ type: 'connect' }))
  return { channel, link: secureLink(channel) }
}
