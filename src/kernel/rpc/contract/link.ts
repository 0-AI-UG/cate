// A link: one connection to a machine, carrying channels. Channel 0 is the
// machine's own and always there; the client opens one more per workspace.
// Each channel is a frame port, so the rpc server and client, their streams
// and flow control work inside it as over a connection of their own.

import { fromWireError, RpcError, toWireError } from './errors'
import { decodeFrame, encodeFrame, encodeLengthPrefixed, LengthPrefixedReader, type ChannelFrame } from './framing'
import type { Frame } from './messages'
import type { ByteDuplex, FramePort, PortEnd } from './port'

const MACHINE = 0

export interface Link {
  /** The machine's channel. Closing it leaves the machine on purpose: it ends
   *  the link and every channel in it. */
  readonly machine: FramePort
  /** Opens a workspace's channel. Closing the channel leaves the workspace on
   *  purpose. A workspace that is not served closes it with the error. */
  open(workspaceId: string): FramePort
  /** Called once when the link is gone. */
  onClose(listener: (reason?: string) => void): void
  /** Drops the connection, as a lost one: nobody left on purpose. */
  close(reason?: string): void
}

/** Runs a link over a byte pipe. `stream` pipes (sockets) get length
 *  prefixes; `message` pipes (WebSocket, WebRTC) carry one frame per message.
 *  A malformed frame closes it. The runtime passes `accept`, which gets the
 *  channels the client opens. */
export function linkOver(
  duplex: ByteDuplex,
  mode: 'stream' | 'message',
  accept?: (workspaceId: string, channel: FramePort) => void,
): Link {
  const reader = mode === 'stream' ? new LengthPrefixedReader() : null
  const encode = mode === 'stream' ? encodeLengthPrefixed : encodeFrame
  const channels = new Map<number, Channel>()
  let highest = MACHINE
  let closed = false
  let closeListener: (reason?: string) => void = () => {}

  const send = (channel: number, frame: Frame) => {
    if (closed) return
    const bytes = encode(channel, frame)
    // A pipe that is going away refuses writes before it says so. That ends
    // this link; whoever sends to several clients still reaches the others.
    try {
      duplex.write(bytes)
    } catch (err) {
      queueMicrotask(() => drop(err instanceof Error ? err.message : String(err)))
    }
  }
  const sendClose = (channel: number, reason?: string, error?: Error) => send(channel, {
    kind: 'msg',
    msg: { t: 'close', ...(reason ? { reason } : {}), ...(error ? { error: toWireError(error) } : {}) },
  })

  const finish = (reason?: string, end?: PortEnd) => {
    if (closed) return
    closed = true
    // The machine's channel is the first one opened and the last to go.
    for (const channel of [...channels.values()].reverse()) channel.finish(reason, end)
    channels.clear()
    closeListener(reason)
  }
  const drop = (reason?: string) => {
    if (closed) return
    duplex.close(reason)
    finish(reason)
  }

  const add = (id: number): Channel => {
    const channel = new Channel((frame) => send(id, frame), (reason, error) => {
      sendClose(id, reason, error)
      if (id === MACHINE) return drop(reason)
      channels.delete(id)
      channel.finish(reason)
    })
    channels.set(id, channel)
    return channel
  }

  const receive = ({ channel: id, frame }: ChannelFrame) => {
    const channel = channels.get(id)
    const msg = frame.kind === 'msg' ? frame.msg : null
    if (msg?.t === 'open') {
      if (!accept || id <= highest || typeof msg.workspaceId !== 'string') {
        return sendClose(id, undefined, new RpcError('rejected', 'Invalid channel'))
      }
      highest = id
      accept(msg.workspaceId, add(id))
    } else if (msg?.t === 'close') {
      const end: PortEnd = msg.error ? { error: fromWireError(msg.error) } : {}
      if (id === MACHINE) {
        // First: some pipes say they closed before `close` returns, and that
        // end would count as a dropped connection.
        finish(msg.reason, end)
        duplex.close(msg.reason)
      } else if (channel) {
        channels.delete(id)
        channel.finish(msg.reason, end)
      }
    } else {
      // Frames of a channel this side just closed may still arrive.
      channel?.receive(frame)
    }
  }

  const machine = add(MACHINE)
  duplex.onData((bytes) => {
    let frames: ChannelFrame[]
    try {
      frames = reader ? reader.push(bytes) : [decodeFrame(bytes)]
    } catch (err) {
      return drop(err instanceof Error ? err.message : String(err))
    }
    for (const frame of frames) if (!closed) receive(frame)
  })
  duplex.onClose((reason) => finish(reason))

  return {
    machine,
    open(workspaceId) {
      const id = ++highest
      const channel = add(id)
      if (closed) channel.finish('link closed')
      else send(id, { kind: 'msg', msg: { t: 'open', workspaceId } })
      return channel
    },
    onClose(listener) { closeListener = listener },
    close: drop,
  }
}

/** One channel. What arrives before its listeners are set (a workspace still
 *  opening) waits for them. */
class Channel implements FramePort {
  private frames: Frame[] | null = []
  private frameListener: (frame: Frame) => void = () => {}
  private closeListener: ((reason?: string, end?: PortEnd) => void) | null = null
  private ended: [reason?: string, end?: PortEnd] | null = null

  constructor(
    private readonly transmit: (frame: Frame) => void,
    private readonly end: (reason?: string, error?: Error) => void,
  ) {}

  send(frame: Frame): void {
    if (!this.ended) this.transmit(frame)
  }

  onFrame(listener: (frame: Frame) => void): void {
    this.frameListener = listener
    const waiting = this.frames ?? []
    this.frames = null
    waiting.forEach(listener)
  }

  onClose(listener: (reason?: string, end?: PortEnd) => void): void {
    if (this.ended && !this.closeListener) listener(...this.ended)
    this.closeListener = listener
  }

  close(reason?: string, error?: Error): void {
    if (!this.ended) this.end(reason, error)
  }

  receive(frame: Frame): void {
    if (this.frames) this.frames.push(frame)
    else this.frameListener(frame)
  }

  finish(reason?: string, end?: PortEnd): void {
    if (this.ended) return
    this.ended = [reason, end]
    this.closeListener?.(reason, end)
  }
}
