// What ui/app needs from the running client: the device's workspace list,
// the open connections, and how to pair with an unknown runtime. The shell
// builds these at start and installs them once.

import type { MachineSetup } from '@runtime/daemon/contract'
import type { RuntimeUpdates, ShellTransports, WorkspaceConnections } from '@client/connections'
import type { BackgroundRuntimes, WorkspaceList } from '@client/workspaces'

export interface ClientApp {
  workspaces: WorkspaceList
  connections: WorkspaceConnections
  /** Workspaces running on this machine that the sidebar does not show;
   *  absent where the client sees no runtimes of its own machine. */
  background?: BackgroundRuntimes
  /** Bringing runtimes of another version in line with this client. */
  runtimeUpdates: RuntimeUpdates
  /** This client's release version. */
  version: string
  /** The shell's `ShellTransports.pair`; absent on a shell that cannot join
   *  network workspaces. */
  pair?: NonNullable<ShellTransports['pair']>
  /** Setting up and browsing machines this device runs commands on (SSH,
   *  WSL); absent on a shell that cannot run commands. */
  machines?: MachineSetup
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
  return !!tryClientApp()?.workspaces.getSnapshot().open.includes(workspaceId)
}
