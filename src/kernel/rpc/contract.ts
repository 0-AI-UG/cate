// kernel/rpc contract: the runtime protocol. Pure.

import type { AnyCapability, CapabilityProxy } from './contract/capability'

export * from './contract/messages'
export * from './contract/compatibility'
export * from './contract/errors'
export * from './contract/features'
export * from './contract/capability'
export * from './contract/channel'
export * from './contract/framing'
export * from './contract/port'
export * from './contract/link'

/**
 * Every capability of a workspace's channel, keyed by name. Each module adds
 * its declaration next to it:
 *
 *   declare module '@kernel/rpc/contract' {
 *     interface WorkspaceCapabilityRegistry { file: typeof fileCapability }
 *   }
 */
// eslint-disable-next-line @typescript-eslint/no-empty-object-type
export interface WorkspaceCapabilityRegistry {}

/** Every capability of the machine's channel, added the same way. */
// eslint-disable-next-line @typescript-eslint/no-empty-object-type
export interface MachineCapabilityRegistry {}

type ProxyOf<Registry> = {
  readonly [K in keyof Registry]: Registry[K] extends AnyCapability ? CapabilityProxy<Registry[K]> : never
}

/** The typed proxy of one workspace: `runtime.file.read({ path })`. */
export type WorkspaceProxy = ProxyOf<WorkspaceCapabilityRegistry>
/** The typed proxy of one machine: `machine.workspaces.add({ root })`. */
export type MachineProxy = ProxyOf<MachineCapabilityRegistry>
