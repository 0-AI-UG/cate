// The runtime slot: kernel code and everything above asks for the proxy of a
// workspace or of a machine here, by its key on this device; the client layer
// fills it.

import type { MachineProxy, RuntimeProxy } from '../contract'

export type RuntimeResolver = (workspaceKey: string) => RuntimeProxy | null
export type MachineResolver = (machineKey: string) => MachineProxy | null

let runtimes: RuntimeResolver | null = null
let machines: MachineResolver | null = null
let version = 0
const listeners = new Set<() => void>()

/** Installs the resolver. Returns a function that removes it again. */
export function setRuntimeResolver(next: RuntimeResolver | null): () => void {
  runtimes = next
  notifyRuntimesChanged()
  return () => {
    if (runtimes === next) setRuntimeResolver(null)
  }
}

export function setMachineResolver(next: MachineResolver | null): () => void {
  machines = next
  notifyRuntimesChanged()
  return () => {
    if (machines === next) setMachineResolver(null)
  }
}

/** The typed proxy of an open workspace's runtime. Calls queue until it is
 *  connected. Throws when the workspace is not open. */
export function runtimeFor(workspaceKey: string): RuntimeProxy {
  const runtime = tryRuntimeFor(workspaceKey)
  if (!runtime) throw new Error(`No runtime for workspace ${workspaceKey}`)
  return runtime
}

export function tryRuntimeFor(workspaceKey: string): RuntimeProxy | null {
  return runtimes?.(workspaceKey) ?? null
}

/** The typed proxy of a machine this client knows. Calls queue until it is
 *  connected. Throws for an unknown one. */
export function machineFor(machineKey: string): MachineProxy {
  const machine = tryMachineFor(machineKey)
  if (!machine) throw new Error(`No machine ${machineKey}`)
  return machine
}

export function tryMachineFor(machineKey: string): MachineProxy | null {
  return machines?.(machineKey) ?? null
}

/** Called by a resolver's owner when a proxy appears or goes. */
export function notifyRuntimesChanged(): void {
  version++
  for (const listener of [...listeners]) listener()
}

export function subscribeRuntimes(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

/** Increases on every change; a snapshot for useSyncExternalStore. */
export function runtimesVersion(): number {
  return version
}
