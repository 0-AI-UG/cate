// Typed proxies built from capability declarations. One generic
// implementation; there are no per-capability client classes.

import type {
  AnyCapability,
  CallOptions,
  CapabilityProxy,
  MachineProxy,
  MethodSpecs,
  WorkspaceProxy,
  SubscribeOptions,
} from '../contract'
import type { RpcClient } from './client'

export function createCapabilityProxy<C extends AnyCapability>(client: RpcClient, cap: C): CapabilityProxy<C> {
  const proxy: Record<string, unknown> = {}
  for (const [name, spec] of Object.entries(cap.methods as MethodSpecs)) {
    const callSpec = { mutates: spec.mutates, idempotent: spec.idempotent, timeoutMs: spec.timeoutMs, anyVersion: spec.anyVersion }
    proxy[name] = (params?: unknown, opts?: CallOptions) => client.call(cap.name, name, params, callSpec, opts)
  }
  for (const name of Object.keys(cap.streams)) {
    proxy[name] = (params?: unknown, opts?: SubscribeOptions) => client.subscribe(cap.name, name, params, opts)
  }
  return Object.freeze(proxy) as CapabilityProxy<C>
}

/** The proxy of one workspace over every capability the client knows. Pass the
 *  declarations that `WorkspaceCapabilityRegistry` names; a missing one is undefined. */
export function createWorkspaceProxy(client: RpcClient, caps: readonly AnyCapability[]): WorkspaceProxy {
  return createProxies(client, caps) as WorkspaceProxy
}

/** The same for one machine and `MachineCapabilityRegistry`. */
export function createMachineProxy(client: RpcClient, caps: readonly AnyCapability[]): MachineProxy {
  return createProxies(client, caps) as MachineProxy
}

function createProxies(client: RpcClient, caps: readonly AnyCapability[]): unknown {
  const proxy: Record<string, unknown> = {}
  for (const cap of caps) {
    if (cap.name in proxy) throw new Error(`Capability "${cap.name}" given twice`)
    proxy[cap.name] = createCapabilityProxy(client, cap)
  }
  return Object.freeze(proxy)
}
