// The client core's one entry: every shell starts it once with its
// transports, device and features, and gets the connections and the list of
// machines with their workspaces. It fills the client layer's slots itself
// (the session source, page operations, documents), so a shell installs none
// of them. The panel index and capability list come in from the shell, which
// may import the panels layer.

import type { AnyCapability, ClientFeature, DeviceInfo } from '@kernel/rpc/contract'
import type { DeviceStore } from '@kernel/state/contract'
import { declareErrorWords } from '@kernel/interaction'
import { setMachineResolver, setWorkspaceResolver } from '@kernel/rpc/client'
import { Connections, createClientIdentity, createRuntimeUpdates, installClientIdentity, type ClientIdentity, type RuntimeUpdates, type ShellTransports } from '@client/connections'
import { attachDocuments, loadWorkspaceViews } from '@client/document'
import { attachSessions, registerPanelDefinitions, serveSurfaces } from '@client/host'
import { MachineList } from '@client/machines'
import type { AnyPanelDefinition } from '@panels/framework/contract'
import type { WindowId } from '@workspace/document/contract'
import { AGENT_ERROR_WORDS } from '@services/agents/contract'

export interface ClientCoreOptions {
  device: DeviceInfo
  features: readonly ClientFeature[]
  /** The device's documents (machines, window layouts, ...). */
  deviceStore: DeviceStore
  /** The document window this client draws as a dock, in every workspace it
   *  opens. A client that shows panels without docks names none. */
  windowId?: WindowId
  transports: ShellTransports
  version: string
  /** This client's build: the install a runtime of another version is
   *  updated to (`runtime.update`). */
  build?: string
  /** `PANEL_DEFINITIONS`. */
  panels: readonly AnyPanelDefinition[]
  /** `MACHINE_CAPABILITIES` and `WORKSPACE_CAPABILITIES`. */
  capabilities: { machine: readonly AnyCapability[]; workspace: readonly AnyCapability[] }
  /** Before each page operation this client runs: a view may have to mount
   *  and draw while nobody sees it. */
  onSurfaceRequest?: () => void
}

export interface ClientCore {
  identity: ClientIdentity
  connections: Connections
  machines: MachineList
  runtimeUpdates: RuntimeUpdates
  dispose(): void
}

export async function startClientCore(options: ClientCoreOptions): Promise<ClientCore> {
  const views = await loadWorkspaceViews(options.deviceStore)
  registerPanelDefinitions(options.panels)
  declareErrorWords(AGENT_ERROR_WORDS)
  const identity = createClientIdentity({ device: options.device, features: options.features })
  installClientIdentity(identity)
  const connections = new Connections({
    identity,
    transports: options.transports,
    capabilities: options.capabilities,
    version: options.version,
  })
  // `workspaceFor` and `machineFor` answer from these connections, installed
  // once here.
  const stops: (() => void)[] = [
    setMachineResolver((machineKey) => connections.machine(machineKey)?.api ?? null),
    setWorkspaceResolver((workspaceId) => connections.get(workspaceId)?.runtime ?? null),
    () => views.dispose(),
    attachDocuments(connections, views, options.windowId),
  ]
  stops.push(attachSessions(connections))
  stops.push(serveSurfaces(connections, options.onSurfaceRequest))
  const machines = new MachineList({ store: options.deviceStore, connections, runsHere: !!options.transports.dialLocal })
  await machines.load()
  const runtimeUpdates = createRuntimeUpdates({ connections, version: options.version, ...(options.build ? { build: options.build } : {}) })
  stops.push(() => runtimeUpdates.dispose())
  return {
    identity,
    connections,
    machines,
    runtimeUpdates,
    dispose() {
      for (const stop of stops.splice(0).reverse()) {
        try { stop() } catch { /* keep disposing */ }
      }
      connections.dispose()
      machines.dispose()
    },
  }
}
