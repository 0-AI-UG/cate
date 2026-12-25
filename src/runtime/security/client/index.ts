// Client side of the security layer: connect to a runtime whose key this
// device pinned when it paired.

import {
  bytesEqual,
  fingerprint,
  openSecureChannel,
  SecureChannelError,
  type KeyPair,
  type MessagePortLike,
  type SecureChannel,
} from '../contract'

export class PinMismatchError extends SecureChannelError {}

export interface ConnectOptions {
  deviceKeys: KeyPair
  /** The machine's key, pinned when this device paired with it. */
  publicKey: Uint8Array
  handshakeTimeoutMs?: number
}

/** Opens a channel as initiator and aborts unless the runtime's key is the pinned one. */
export async function connectToRuntime(port: MessagePortLike, options: ConnectOptions): Promise<SecureChannel> {
  const channel = await openSecureChannel(port, {
    role: 'initiator',
    staticKeys: options.deviceKeys,
    handshakeTimeoutMs: options.handshakeTimeoutMs,
  })
  if (!bytesEqual(channel.remoteStatic, options.publicKey)) {
    const error = new PinMismatchError(
      `the machine presented key ${fingerprint(channel.remoteStatic)}, pinned ${fingerprint(options.publicKey)}`,
    )
    channel.close(error)
    throw error
  }
  return channel
}
