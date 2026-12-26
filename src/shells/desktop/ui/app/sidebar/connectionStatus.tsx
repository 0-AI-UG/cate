// Connections as the sidebar shows them: a machine's state once, under its
// name, and on a workspace row only what is the workspace's own. What is
// wrong with a workspace is explained and resolved in that workspace (its
// ConnectionBlocker); what can be done about a machine is in its menu too.

import { AlertTriangle } from 'lucide-react'
import { useConnectionState } from '../../client/connections'
import { Spinner, Tooltip, showMessage } from '../../kernel/interaction'
import {
  connectionStatus, folderName, runtimeMismatch,
  type ConnectionRemedy, type ConnectionState, type ConnectionStatus, type MachineConnection, type WorkspaceConnection,
} from '@client/connections'
import { isReconnecting, overlappedWorkspace, stopOverlapping } from '@client/machines'
import { clientUi, errorMessage } from '@kernel/interaction'
import { clientApp, tryClientApp } from '../app'
import { runWindowAction } from '../actions/run'
import { removeWorkspaces, selectWorkspace } from '../navigation'
import { useUIStore } from '../state/uiStore'
import { useRequiredRuntimeUpdate } from '../workspace/RuntimeMismatch'
import { confirmStop, runningOn } from '../workspace/stopWorkspace'

/** The connection's state in words; null when connected or there is no
 *  connection. */
export function statusOf(connection: WorkspaceConnection | MachineConnection | undefined, state: ConnectionState): ConnectionStatus | null {
  const app = tryClientApp()
  if (!connection) return null
  const machine = 'machine' in connection ? connection.machine : connection
  return connectionStatus(state, { startsRuntime: connection.startsRuntime, version: app?.version ?? '', requiredUpdate: app?.runtimeUpdates.required(machine) })
}

export interface ConnectionAction {
  label: string
  run: () => void
}

/** Updates Cate on a machine, saying first what that ends. */
export async function updateMachine(connection: MachineConnection): Promise<void> {
  const { machines, runtimeUpdates } = clientApp()
  const name = machines.machine(connection.key)?.name ?? 'the computer'
  const running = runningOn(connection.key)
  const response = await showMessage({
    type: 'warning',
    message: `Update Cate on ${name}?`,
    detail: [
      'This stops the terminals and agents of every workspace on it, for everyone.',
      ...(running.length > 0 ? ['', 'Still running:', ...running] : []),
    ].join('\n'),
    buttons: ['Update and Restart', 'Cancel'],
    defaultId: 1,
    cancelId: 1,
  })
  if (response !== 0) return
  const failure = await runtimeUpdates.update(connection)
  if (failure) clientUi().showError(failure)
}

/** What a remedy does for a machine; null for one about a workspace. */
function machineAction(connection: MachineConnection, remedy: ConnectionRemedy): ConnectionAction | null {
  switch (remedy) {
    case 'updateRuntime': return { label: 'Update…', run: () => void updateMachine(connection) }
    case 'updateApp': return { label: 'Check for Updates…', run: () => runWindowAction('checkForUpdates') }
    case 'retry':
    case 'start': return { label: 'Try again', run: () => connection.retryNow() }
    case 'pair': return {
      label: 'Pair again…',
      run: () => useUIStore.getState().openConnectComputer({ computer: tryClientApp()?.machines.machine(connection.key)?.name }),
    }
    default: return null
  }
}

function workspaceAction(connection: WorkspaceConnection, state: ConnectionState, remedy: ConnectionRemedy): ConnectionAction | null {
  const machines = tryClientApp()?.machines
  const id = connection.workspaceId
  switch (remedy) {
    // The workspace's card runs the update and says what it ends.
    case 'updateRuntime': return { label: 'Update…', run: () => void selectWorkspace(id) }
    case 'retry': return { label: 'Try again', run: () => connection.retryNow() }
    case 'start': return { label: 'Open Workspace', run: () => connection.retryNow() }
    case 'remove': return { label: 'Remove Workspace…', run: () => void removeWorkspaces([id]) }
    case 'stopOverlapping': {
      if (state.kind !== 'refused' || !state.overlaps || !machines) return null
      const name = folderName(state.overlaps.root)
      return {
        label: `Close ${name} and open this`,
        run: () => void stopOverlapping(machines, connection, confirmStop(name))
          .catch((err: unknown) => clientUi().showError(errorMessage(err, `Could not close ${name}`))),
      }
    }
    case 'openOverlapping': {
      const other = overlappedWorkspace(connection)
      if (state.kind !== 'refused' || !state.overlaps || !other) return null
      return { label: `Open ${folderName(state.overlaps.root)}`, run: () => void selectWorkspace(other) }
    }
    default: return machineAction(connection.machine, remedy)
  }
}

/** What the person can do about a connection state, main action first. */
export function connectionActions(connection: WorkspaceConnection | MachineConnection | undefined, state: ConnectionState): ConnectionAction[] {
  const status = statusOf(connection, state)
  if (!connection || !status) return []
  return status.remedies
    .map((remedy) => ('machine' in connection ? workspaceAction(connection, state, remedy) : machineAction(connection, remedy)))
    .filter((a): a is ConnectionAction => a !== null)
}

/** What the person can do about a machine now, in its menu and its settings:
 *  the actions of its state, and dialing it again while that can help. */
export function machineActions(machine: string, connection: MachineConnection | undefined, state: ConnectionState): ConnectionAction[] {
  const actions = connectionActions(connection, state).filter((action) => action.label !== 'Try again')
  const down = state.kind === 'offline' || state.kind === 'stopped' || state.kind === 'refused' || state.kind === 'closed'
  return down ? [...actions, { label: 'Reconnect', run: () => { clientApp().machines.connect(machine) } }] : actions
}

/** A machine's state in one or two words, null while all is well. `detail`
 *  says more on hover. */
export function useMachineStatus(connection: MachineConnection | undefined): { label: string; detail?: string; busy?: boolean } | null {
  const state = useConnectionState(connection)
  const mismatch = useRequiredRuntimeUpdate(connection)
  if (!connection) return { label: 'Not connected' }
  if (state.kind === 'connecting' || isReconnecting(state)) return { label: 'Connecting', busy: true }
  const detail = statusOf(connection, state)?.message
  const update = mismatch ?? runtimeMismatch(state, tryClientApp()?.version ?? '')
  if (update) return { label: update.update === 'app' ? 'Update Cate' : 'Needs an update', detail }
  switch (state.kind) {
    case 'offline': return { label: 'Offline', detail }
    case 'stopped': return { label: 'Stopped', detail }
    case 'refused': return { label: state.unpaired ? 'Not paired' : 'Refused', detail }
    case 'closed': return { label: 'Not connected' }
    default: return null
  }
}

/** The workspace's connection in its sidebar row: a spinner while it
 *  connects or reconnects after a drop (within `RECONNECT_GRACE_MS`), a
 *  warning triangle while something needs the person (its status title on
 *  hover), nothing otherwise. Under a machine's heading (`underMachine`) the
 *  machine's own trouble shows there and not here. What is wrong and what to
 *  do about it is the workspace's own card (ConnectionBlocker), once
 *  selected. */
export function WorkspaceStatus({ connection, underMachine = false }: { connection: WorkspaceConnection | undefined; underMachine?: boolean }): JSX.Element | null {
  const state = useConnectionState(connection)
  const machine = useConnectionState(connection?.machine)
  const mismatch = useRequiredRuntimeUpdate(connection?.machine)
  if (!connection || (underMachine && (machine.kind !== 'connected' || mismatch))) return null
  if (state.kind === 'connecting' || isReconnecting(state)) {
    const label = state.kind === 'connecting' ? 'Connecting' : 'Reconnecting'
    return (
      <span className="flex h-4 w-4 flex-shrink-0 items-center justify-center text-muted" data-connection-status={state.kind}>
        <Spinner size={12} label={label} />
      </span>
    )
  }
  const title = statusOf(connection, state)?.title
  if (!title) return null
  return (
    <Tooltip label={title}>
      <span role="img" className="flex h-4 w-4 flex-shrink-0 items-center justify-center text-muted" data-connection-status={state.kind} aria-label={title}>
        <AlertTriangle size={13} />
      </span>
    </Tooltip>
  )
}
