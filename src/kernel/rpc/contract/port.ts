// The frame port: the one thing the rpc server and client need. A channel of
// a link is one (link.ts); transports provide the byte pipe under the link.

import { decodeFrame, encodeFrame } from './framing'
import type { Frame } from './messages'

/** The other side ended this port on purpose. */
export interface PortEnd {
  /** Why the runtime does not serve it (any longer). */
  error?: Error
}

export interface FramePort {
  send(frame: Frame): void
  /** One listener; setting it again replaces it. */
  onFrame(listener: (frame: Frame) => void): void
  /** One listener; called once when either side closes. `end` is there only
   *  when the other side closed on purpose, not when the connection dropped. */
  onClose(listener: (reason?: string, end?: PortEnd) => void): void
  close(reason?: string, error?: Error): void
}

/** A raw byte pipe: a socket (a stream of chunks) or a message channel (one
 *  frame per message). */
export interface ByteDuplex {
  write(bytes: Uint8Array): void
  onData(listener: (bytes: Uint8Array) => void): void
  onClose(listener: (reason?: string) => void): void
  close(reason?: string): void
}

/**
 * Two connected in-memory ports. Delivery is asynchronous and every frame goes
 * through the message codec, so tests see what a real transport would carry.
 */
export function createMemoryPortPair(): [FramePort, FramePort] {
  interface End {
    frame: (frame: Frame) => void
    close: (reason?: string, end?: PortEnd) => void
  }
  const ends: [End, End] = [
    { frame: () => {}, close: () => {} },
    { frame: () => {}, close: () => {} },
  ]
  // `closed` stops new sends; frames already sent still arrive, then the close.
  let closed = false
  let finished = false
  const make = (self: 0 | 1): FramePort => {
    const peer = ends[self === 0 ? 1 : 0]
    return {
      send(frame) {
        if (closed) return
        const body = encodeFrame(0, frame)
        queueMicrotask(() => { if (!finished) peer.frame(decodeFrame(body).frame) })
      },
      onFrame(listener) { ends[self].frame = listener },
      onClose(listener) { ends[self].close = listener },
      close(reason, error) {
        if (closed) return
        closed = true
        queueMicrotask(() => {
          finished = true
          ends[self].close(reason)
          peer.close(reason, error ? { error } : {})
        })
      },
    }
  }
  return [make(0), make(1)]
}
