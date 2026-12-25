// What a shell provides so the client core can reach machines: raw byte
// pipes. The link, the protocol and what a person sees are the client's.

import type { ByteDuplex } from '@kernel/rpc/contract'
import type { Machine } from '@runtime/daemon/contract'
import type { NetworkTarget } from '@runtime/transports/contract'

/** How this device reaches a machine: it is this one, commands run on it
 *  (SSH, WSL), or this device paired with it. */
export type MachineTarget = { kind: 'this' } | Machine | ({ kind: 'paired' } & NetworkTarget)

export interface ShellTransports {
  /** Connects to this computer's runtime, starting it when nothing answers.
   *  A stream pipe. A device that runs no Cate itself leaves it out. */
  dialLocal?(): Promise<ByteDuplex>
  /** Runs the bridge to the machine's runtime, installing this app's runtime
   *  there first when it is missing. A stream pipe. A shell that cannot run
   *  commands on other machines leaves it out. */
  dialCommand?(machine: Machine): Promise<ByteDuplex>
  /** A message pipe to a paired machine, already inside the security layer. */
  dialNetwork?(target: NetworkTarget): Promise<ByteDuplex>
  /** A TCP connection to a loopback port of this computer. */
  dialLoopbackTcp?(port: number): Promise<ByteDuplex>
  /** Pairs with the machine behind a pairing link or a typed code, where the
   *  device key lives. Returns how to dial it from now on. */
  pair?(link: string): Promise<NetworkTarget>
}

const fail = (message: string): never => { throw new Error(message) }

/** Opens the pipe to a machine. */
export async function dialTarget(transports: ShellTransports, target: MachineTarget): Promise<ByteDuplex> {
  switch (target.kind) {
    case 'this':
      return transports.dialLocal?.() ?? fail('This device does not run Cate itself')
    case 'paired': {
      const { machineId, endpoints, publicKey } = target
      return transports.dialNetwork?.({ machineId, endpoints, publicKey }) ?? fail('This client cannot reach machines over the network')
    }
    default:
      return transports.dialCommand?.(target) ?? fail('This client cannot run commands on other machines')
  }
}
