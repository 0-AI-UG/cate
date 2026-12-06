// IPC for the client transports and web partitions. A dial answers with a
// MessagePort posted to the calling renderer (one port per connection), whose
// other end the transport process holds; the loopback web proxy asks a
// renderer for a loopback pipe the same way.

import { randomUUID } from 'node:crypto'
import { MessageChannelMain, type MessagePortMain, type WebContents } from 'electron'
import type { LocalRuntime } from '@runtime/daemon/desktop'
import { isMachine } from '@runtime/daemon/contract'
import { DESKTOP_CHANNELS as C, type DesktopNetworkTarget } from '../contract'
import { handle } from './ipc'
import { awaitPortPipe } from './pipes'
import type { TransportHost } from './transportHost'
import type { LoopbackDialer, WebPartitions } from './webPartitions'

function pipeId(value: unknown): string {
  if (typeof value !== 'string' || !/^[\w-]{1,64}$/.test(value)) throw new Error('invalid pipe id')
  return value
}

/** Hands a connection's port to the renderer that dialed it. */
function deliver(contents: WebContents, pipe: string, port: MessagePortMain): void {
  if (contents.isDestroyed()) port.close()
  else contents.postMessage(C.pipePort, { pipe }, [port])
}

const releasing = new WeakSet<WebContents>()

/** A renderer as the loopback dialer of the workspaces it serves. */
function rendererDialer(contents: WebContents): LoopbackDialer {
  return {
    id: contents.id,
    isDestroyed: () => contents.isDestroyed(),
    dial(runtimeId, port) {
      const { port1, port2 } = new MessageChannelMain()
      contents.postMessage(C.loopbackRequest, { runtimeId, port, pipe: randomUUID() }, [port2])
      return awaitPortPipe(port1)
    },
  }
}

export function registerTransportIpc(deps: {
  transports: TransportHost
  /** The workspaces running on this machine now. */
  listLocal(): Promise<Pick<LocalRuntime, 'root'>[]>
  partitions: WebPartitions
}): void {
  const { transports, partitions } = deps

  handle(C.dialLocal, async (event, pipe: unknown, root: unknown, attachOnly: unknown) => {
    const id = pipeId(pipe)
    if (typeof root !== 'string' || !root) throw new Error('no workspace root')
    deliver(event.sender, id, await transports.dial({ kind: 'local', root, attachOnly: attachOnly === true }))
  })
  handle(C.listLocal, () => deps.listLocal())
  handle(C.dialMachine, async (event, pipe: unknown, machine: unknown, root: unknown) => {
    const id = pipeId(pipe)
    if (!isMachine(machine)) throw new Error('invalid machine')
    if (typeof root !== 'string' || !root.startsWith('/') || /[\0\r\n]/.test(root)) throw new Error('invalid workspace root')
    deliver(event.sender, id, await transports.dial({ kind: 'machine', machine, root }))
  })
  handle(C.dialNetwork, async (event, pipe: unknown, target: DesktopNetworkTarget) => {
    const id = pipeId(pipe)
    deliver(event.sender, id, await transports.dial({ kind: 'network', target }))
  })
  handle(C.dialLoopbackTcp, async (event, pipe: unknown, port: unknown) => {
    const id = pipeId(pipe)
    deliver(event.sender, id, await transports.dial({ kind: 'loopbackTcp', port: Number(port) }))
  })
  handle(C.pair, async (_event, request: { link: string; deviceName?: string }) => {
    if (!request || typeof request.link !== 'string') throw new Error('no pairing link or code')
    // The transport process answers with the words to show, never the reason.
    return transports.pair({ link: request.link, ...(typeof request.deviceName === 'string' ? { deviceName: request.deviceName } : {}) })
  })

  handle(C.webPartition, (event, workspace: { runtimeId: string; reachesClientNetwork: boolean }) => {
    const contents = event.sender
    if (!releasing.has(contents)) {
      releasing.add(contents)
      const id = contents.id
      contents.once('destroyed', () => partitions.releaseDialer(id))
    }
    return partitions.partitionFor(String(workspace?.runtimeId ?? ''), rendererDialer(contents), workspace?.reachesClientNetwork === true)
  })
  handle(C.webRelease, (event, workspace: { runtimeId: string }) => {
    partitions.release(String(workspace?.runtimeId ?? ''), event.sender.id)
  })
}
