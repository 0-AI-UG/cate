// Starting the client core on a phone: the device, the
// client identity, the connections and the list of computers, over the native
// bridge. No UI here; the app renders the core's state natively.

import type { Connections, RuntimeUpdates, ShellTransports } from '@client/connections'
import { startClientCore } from '@client/core'
import { installLinkSettings } from '@client/host'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import type { MachineList } from '@client/machines'
import { knownFeatures } from '@kernel/rpc/contract'
import { RUNTIME_BUILD, RUNTIME_VERSION } from '@runtime/daemon/contract'
import { encodePublicKey } from '@runtime/security/contract'
import type { MobileBridge } from '../contract'
import { createDeviceStore, loadDeviceKeys } from './device'
import { createMobileShellTransports } from './transports'
import { MACHINE_CAPABILITIES, WORKSPACE_CAPABILITIES } from '@panels/capabilities'
import { sharedClientSettingsTable, type SharedClientSettings } from '@panels/settings'
import { createClientSettingsStore, type ClientSettingsStore } from '@kernel/settings/client'

export interface MobileClient {
  connections: Connections
  machines: MachineList
  /** Bringing runtimes of another version in line with this app. */
  runtimeUpdates: RuntimeUpdates
  /** Runtime release associated with this core; compatibility gates connecting. */
  version: string
  pair: NonNullable<ShellTransports['pair']>
  /** This device's client settings (the shared slices). */
  settings: ClientSettingsStore<SharedClientSettings>
}

export async function bootMobileClient(bridge: MobileBridge): Promise<MobileClient> {
  const info = await bridge('app.info', {})
  const device = createDeviceStore(bridge)
  const deviceKeys = await loadDeviceKeys(bridge)

  const transports = createMobileShellTransports({
    bridge,
    deviceKeys,
    deviceName: info.device,
  })
  // The core is built from this checkout's sources, like the runtime it
  // talks to, so it carries the same version.
  const { connections, machines, runtimeUpdates } = await startClientCore({
    device: { name: info.device, publicKey: encodePublicKey(deviceKeys.publicKey), kind: 'phone' },
    features: knownFeatures(info.features),
    deviceStore: device,
    transports,
    version: RUNTIME_VERSION,
    build: RUNTIME_BUILD,
    panels: PANEL_DEFINITIONS,
    capabilities: { machine: MACHINE_CAPABILITIES, workspace: WORKSPACE_CAPABILITIES },
  })
  const settings = createClientSettingsStore(device, sharedClientSettingsTable)
  await settings.load()
  installLinkSettings(settings)
  return {
    connections,
    machines,
    runtimeUpdates,
    version: RUNTIME_VERSION,
    pair: transports.pair!,
    settings,
  }
}
