// The proxy slot: kernel code and everything above asks for the proxy of a
// workspace or of a machine here, by its key on this device; the client layer
// fills it.

import type { MachineProxy, WorkspaceProxy } from '../contract'

export type WorkspaceResolver = (workspaceKey: string) => WorkspaceProxy | null
export type MachineResolver = (machineKey: string) => MachineProxy | null

let workspaces: WorkspaceResolver | null = null
let machines: MachineResolver | null = null
let version = 0
const listeners = new Set<() => void>()

/** Installs the resolver. Returns a function that removes it again. */
export function setWorkspaceResolver(next: WorkspaceResolver | null): () => void {
  workspaces = next
  notifyProxiesChanged()
  return () => {
    if (workspaces === next) setWorkspaceResolver(null)
  }
}

export function setMachineResolver(next: MachineResolver | null): () => void {
  machines = next
  notifyProxiesChanged()
  return () => {
    if (machines === next) setMachineResolver(null)
  }
}

/** The typed proxy of an open workspace. Calls queue until it is
 *  connected. Throws when the workspace is not open. */
export function workspaceFor(workspaceKey: string): WorkspaceProxy {
  const workspace = tryWorkspaceFor(workspaceKey)
  if (!workspace) throw new Error(`No open workspace ${workspaceKey}`)
  return workspace
}

export function tryWorkspaceFor(workspaceKey: string): WorkspaceProxy | null {
  return workspaces?.(workspaceKey) ?? null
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
export function notifyProxiesChanged(): void {
  version++
  for (const listener of [...listeners]) listener()
}

export function subscribeProxies(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

/** Increases on every change; a snapshot for useSyncExternalStore. */
export function proxiesVersion(): number {
  return version
}
