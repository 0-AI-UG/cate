// What a shell provides so the client core can reach runtimes: raw byte
// pipes. Framing, the protocol and (for the network) the security layer are
// the client's.

import type { ByteDuplex } from '@kernel/rpc/contract'
import type { Machine } from '@runtime/daemon/contract'
import type { NetworkEndpoint, NetworkTarget } from '@runtime/transports/contract'

/** How a client reaches a runtime. The transport decides who is admitted,
 *  never how the runtime serves the client (7.5). */
export type ConnectionTarget =
  | { kind: 'local'; root: string }
  /** A machine this client runs commands on (SSH, WSL): its bridge carries
   *  the runtime's local socket. */
  | { kind: 'machine'; machine: Machine; root: string }
  | ({ kind: 'network' } & NetworkTarget)

export type ConnectionKind = ConnectionTarget['kind']

export interface ShellTransports {
  /** Computes the runtimeId of `root`, connects to its local socket and
   *  starts the runtime when nothing answers (7.3). A stream pipe. */
  dialLocal(root: string): Promise<ByteDuplex>
  /** Connects to an already running local runtime. Fails if it is absent. */
  attachLocal?(root: string): Promise<ByteDuplex>
  /** The runtimes running on this machine now (7.3: a live `runtime.json`
   *  whose socket answers), whichever client started them. A shell with no
   *  runtimes on its own machine leaves it out. */
  listLocal?(): Promise<RunningLocalRuntime[]>
  /** Runs the bridge to the runtime of `root` on `machine`, installing this
   *  app's runtime there first when it is missing, and starting the runtime
   *  when nothing answers. A stream pipe. A shell that cannot run commands
   *  on other machines leaves it out. */
  dialMachine?(machine: Machine, root: string): Promise<ByteDuplex>
  /** A message pipe to a paired runtime, already inside the security layer.
   *  Filled in by the network wave; a shell without it reaches local
   *  runtimes only. */
  dialNetwork?(target: NetworkTarget): Promise<ByteDuplex>
  /** A TCP connection to a loopback port of this machine (12.3). */
  dialLoopbackTcp(port: number): Promise<ByteDuplex>
  /** Pairs with the runtime behind a `cate://pair` link or a typed code
   *  (7.7), where the device key lives, and pins the runtime's key. A shell
   *  that cannot join network workspaces leaves it out; one without a
   *  privileged process implements it with `pairWithRuntime` from
   *  runtime/pairing over a raw pre-security port. */
  pair?(link: string): Promise<PairedRuntime>
}

/** A runtime this device just paired with. */
export interface PairedRuntime {
  runtimeId: string
  /** Where it was reached; stored with the paired workspace. */
  endpoints: NetworkEndpoint[]
  /** Its static key, pinned in `known-runtimes`. */
  publicKey: Uint8Array
}

/** A runtime running on this machine. */
export interface RunningLocalRuntime {
  /** Its workspace root, canonical (`realpath`). */
  root: string
}
