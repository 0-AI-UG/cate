// The messages between main and the transport process (architecture 15).
// Calls go both ways: main asks the transport process to dial or pair; the
// transport process asks main for what only main does (start a local runtime,
// install on a machine, known-runtimes.json, withdrawing ssh prompts). A dial
// carries the MessagePort its bytes travel on. Electron-free, so both
// processes and the tests share it.

import type { Machine } from '@runtime/daemon/contract'
import type { AskpassPaths } from '@runtime/daemon/desktop'
import type { KeyPair } from '@runtime/security/contract'
import type { DesktopNetworkTarget, PairResult } from '../contract'

/** What the transport process starts with. */
export interface TransportInit {
  deviceKeys: KeyPair
  deviceName: string
  /** The runtime build machines run; absent in a build without one. */
  build?: string
  connectUrl?: string
  /** ssh prompts are asked by main's askpass server. */
  askpass?: AskpassPaths
}

export type TransportTarget =
  | { kind: 'local'; root: string; attachOnly: boolean }
  | { kind: 'machine'; machine: Machine; root: string }
  | { kind: 'network'; target: DesktopNetworkTarget }
  | { kind: 'loopbackTcp'; port: number }

/** Main asks the transport process. */
export interface TransportCalls {
  /** Connects `target` and relays it over the port sent with the call. */
  dial(target: TransportTarget): Promise<void>
  pair(request: { link: string; deviceName?: string }): Promise<PairResult>
}

/** The transport process asks main. */
export interface MainCalls {
  /** Starts the workspace's runtime (or finds it running); its socket. */
  startLocal(root: string): Promise<string>
  ensureMachineRuntime(machine: Machine): Promise<void>
  readKnownRuntimes(): Promise<unknown>
  writeKnownRuntimes(value: unknown): Promise<void>
  withdrawPrompts(owner: string): Promise<void>
}

type Handlers<T> = { [K in keyof T]: T[K] extends (...args: infer A) => Promise<infer R> ? (ports: unknown[], ...args: A) => Promise<R> : never }

type Message =
  | { t: 'init'; init: TransportInit }
  | { t: 'call'; id: number; method: string; args: unknown[] }
  | { t: 'reply'; id: number; result?: unknown; error?: string }

export type TransportMessage = Message

/** One side of the call channel: `call` the other side, `receive` its
 *  messages. Errors cross as their message only. */
export function createCallChannel<Mine, Theirs>(
  post: (message: Message, ports?: unknown[]) => void,
  handlers: Handlers<Mine>,
) {
  let next = 0
  const pending = new Map<number, { resolve(value: unknown): void; reject(error: Error): void }>()
  return {
    call<K extends keyof Theirs & string>(
      method: K,
      args: Theirs[K] extends (...args: infer A) => unknown ? A : never,
      ports?: unknown[],
    ): Theirs[K] extends (...args: never[]) => infer R ? R : never {
      const id = ++next
      const result = new Promise((resolve, reject) => pending.set(id, { resolve, reject }))
      post({ t: 'call', id, method, args }, ports)
      return result as never
    },
    receive(message: Message, ports: unknown[]): void {
      if (message.t === 'reply') {
        const waiter = pending.get(message.id)
        if (!waiter) return
        pending.delete(message.id)
        if (message.error !== undefined) waiter.reject(new Error(message.error))
        else waiter.resolve(message.result)
        return
      }
      if (message.t !== 'call') return
      const handler = (handlers as Record<string, ((ports: unknown[], ...args: unknown[]) => Promise<unknown>) | undefined>)[message.method]
      const run = handler ? Promise.resolve().then(() => handler(ports, ...message.args)) : Promise.reject(new Error(`unknown call ${message.method}`))
      run.then(
        (result) => post({ t: 'reply', id: message.id, result }),
        (error: unknown) => post({ t: 'reply', id: message.id, error: error instanceof Error ? error.message : String(error) }),
      )
    },
    /** Fails every call still waiting (the other side went away). */
    failAll(reason: string): void {
      for (const waiter of pending.values()) waiter.reject(new Error(reason))
      pending.clear()
    },
  }
}
