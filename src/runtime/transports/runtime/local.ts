// Runtime side of the local transport: every connection accepted on the bound
// socket is a link, length-prefixed frames on the stream.

import type net from 'node:net'
import { linkOver } from '@kernel/rpc/contract'
import { FRAME_MODE } from '../contract'
import { socketDuplex } from '../node'
import type { ChannelServer } from './channels'

export interface LocalListener {
  /** Starts serving, including connections that arrived since `serveLocal`. */
  open(): void
  /** Stops accepting and drops every open connection. */
  close(): Promise<void>
}

/**
 * Takes over an already-bound server (the socket lock from runtime/data)
 * with the `early` connections it accepted meanwhile. A client can connect
 * as soon as the socket exists; connections wait until `open()`, when the
 * machine is ready to serve.
 */
export function serveLocal(server: net.Server, channels: ChannelServer, early: readonly net.Socket[] = []): LocalListener {
  const sockets = new Set<net.Socket>()
  let waiting: net.Socket[] | null = []
  const serve = (socket: net.Socket) => {
    if (!socket.destroyed) channels.machine(linkOver(socketDuplex(socket), FRAME_MODE.local, channels.workspace).machine)
  }
  const onConnection = (socket: net.Socket) => {
    // Startup can hold clients before socketDuplex installs its handlers.
    socket.on('error', () => socket.destroy())
    sockets.add(socket)
    socket.once('close', () => sockets.delete(socket))
    if (waiting) waiting.push(socket)
    else serve(socket)
  }
  early.forEach(onConnection)
  server.on('connection', onConnection)
  return {
    open() {
      const held = waiting ?? []
      waiting = null
      held.forEach(serve)
    },
    close: () => new Promise<void>((resolve) => {
      server.off('connection', onConnection)
      waiting = null
      for (const socket of sockets) socket.destroy()
      if (!server.listening) return resolve()
      server.close(() => resolve())
    }),
  }
}
