// What ui/app needs from the running client: the machines this device knows,
// the connections to them, and how to reach another one. The shell builds
// these at start and installs them once.

import type { MachineSetup } from '@runtime/daemon/contract'
import type { Connections, RuntimeUpdates, ShellTransports } from '@client/connections'
import type { MachineList } from '@client/machines'

export interface ClientApp {
  machines: MachineList
  connections: Connections
  /** Bringing runtimes of another version in line with this client. */
  runtimeUpdates: RuntimeUpdates
  /** This client's release version. */
  version: string
  /** The shell's `ShellTransports.pair`; absent on a shell that cannot pair
   *  with another machine. */
  pair?: NonNullable<ShellTransports['pair']>
  /** Setting up machines this device runs commands on (SSH, WSL); absent on
   *  a shell that cannot run commands. */
  setup?: MachineSetup
}

let installed: ClientApp | null = null
const listeners = new Set<() => void>()

export function installClientApp(app: ClientApp | null): void {
  installed = app
  for (const l of [...listeners]) l()
}

export function clientApp(): ClientApp {
  if (!installed) throw new Error('No client app installed')
  return installed
}

export function tryClientApp(): ClientApp | null {
  return installed
}

/** The workspace is one this client has open. */
export function isWorkspaceOpen(workspaceId: string): boolean {
  return !!tryClientApp()?.machines.getSnapshot().open.includes(workspaceId)
}
