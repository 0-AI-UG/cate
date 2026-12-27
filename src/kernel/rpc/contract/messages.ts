// Messages of the runtime protocol. Parameters are named
// objects, never positional arrays. A stream is a `req` whose method names a
// declared stream: its events arrive as `evt` (and binary chunks) keyed by the
// request id, and its `res` ends it.

import type { WireError } from './errors'

export interface DeviceInfo {
  name: string
  /** The device's hex X25519 public key; '' for a connection that is no
   *  device (`cate serve`). Checked against the handshake on network
   *  transports; the local socket's door is the machine's user. */
  publicKey: string
  /** What the person holds, so others can draw it. Absent: a computer. */
  kind?: DeviceKind
}

export type DeviceKind = 'computer' | 'phone'

/** Hello payload of a client. Fixed for the channel. */
export interface ClientHello {
  clientId: string
  device: DeviceInfo
  /** Unknown entries are ignored by the receiver. */
  features: string[]
}

/** Hello payload of a caller (the CLI). */
export interface CallerHello {
  token: string
}

export interface HelloMessage {
  t: 'hello'
  /** App or daemon release version, for diagnostics and updates. */
  version: string
  /** Peers connect only when their compatibility versions match. */
  compatibilityVersion: number
  /** Runtime only: the build it runs (version plus a source hash). */
  build?: string
  /** Runtime only: new at every start. Ops are remembered only within one. */
  epoch?: string
  client?: ClientHello
  caller?: CallerHello
  /** Runtime only: the connection was refused (bad token, device mismatch). */
  error?: WireError
}

export interface ReqMessage {
  t: 'req'
  id: number
  cap: string
  method: string
  params?: unknown
  /** `clientId:counter`, on calls that change something. */
  opId?: string
}

export type ResMessage =
  | { t: 'res'; id: number; result?: unknown }
  | { t: 'res'; id: number; error: WireError }

export interface EvtMessage {
  t: 'evt'
  stream: number
  data: unknown
}

export interface CancelMessage {
  t: 'cancel'
  id: number
}

/** Flow control: the receiver of a byte stream delivered `bytes` more bytes. */
export interface AckMessage {
  t: 'ack'
  stream: number
  bytes: number
}

/** The client opens a workspace's channel: the first frame of a new channel
 *  number. */
export interface OpenMessage {
  t: 'open'
  workspaceId: string
}

/** Either side ends a channel on purpose. Ending channel 0 ends the link. */
export interface CloseMessage {
  t: 'close'
  reason?: string
  /** Runtime only: why the workspace is not served (any longer). */
  error?: WireError
}

export type Message = OpenMessage | CloseMessage | HelloMessage | ReqMessage | ResMessage | EvtMessage | CancelMessage | AckMessage

/** What every transport carries: a JSON message or a binary chunk of a stream. */
export type Frame =
  | { kind: 'msg'; msg: Message }
  | { kind: 'bytes'; streamId: number; bytes: Uint8Array }

const MESSAGE_TYPES: ReadonlySet<string> = new Set(['open', 'close', 'hello', 'req', 'res', 'evt', 'cancel', 'ack'])

export function isMessage(value: unknown): value is Message {
  return typeof value === 'object' && value !== null && MESSAGE_TYPES.has((value as { t?: unknown }).t as string)
}
