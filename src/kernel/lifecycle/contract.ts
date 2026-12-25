// kernel/lifecycle: a bus for client presence, so generic code never names a
// feature. Pure: the bus holds listeners only. The machine has one, and each
// open workspace its own.

import type { ClientFeature, DeviceInfo } from '@kernel/rpc/contract'

/** A client connection as the runtime sees it. A client that reconnects is a
 *  new connection with the same `clientId`. */
export interface ClientConnection {
  connectionId: number
  clientId: string
  device: DeviceInfo
  features: readonly ClientFeature[]
}

type Unsubscribe = () => void

export interface LifecycleBus {
  onClientConnected(listener: (client: ClientConnection) => void): Unsubscribe
  /** `onPurpose`: the client left, its connection did not just drop. */
  onClientGone(listener: (client: ClientConnection, onPurpose: boolean) => void): Unsubscribe
  emitClientConnected(client: ClientConnection): void
  emitClientGone(client: ClientConnection, onPurpose: boolean): void
}

export function createLifecycleBus(onListenerError: (err: unknown) => void = () => {}): LifecycleBus {
  const connected = new Set<(client: ClientConnection) => void>()
  const gone = new Set<(client: ClientConnection, onPurpose: boolean) => void>()

  const add = <T>(set: Set<T>, listener: T): Unsubscribe => {
    set.add(listener)
    return () => { set.delete(listener) }
  }
  const emit = <A extends unknown[]>(set: Set<(...args: A) => void>, ...args: A) => {
    for (const listener of [...set]) {
      try { listener(...args) } catch (err) { onListenerError(err) }
    }
  }

  return {
    onClientConnected: (listener) => add(connected, listener),
    onClientGone: (listener) => add(gone, listener),
    emitClientConnected: (client) => emit(connected, client),
    emitClientGone: (client, onPurpose) => emit(gone, client, onPurpose),
  }
}
