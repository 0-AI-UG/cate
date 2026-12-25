import type { FramePort } from '@kernel/rpc/contract'

/** Who serves the channels of a connection, whatever carried it in. */
export interface ChannelServer {
  /** The machine's channel, one per connection. */
  machine(channel: FramePort): void
  /** A workspace's channel the client opened. */
  workspace(workspaceId: string, channel: FramePort): void
}
