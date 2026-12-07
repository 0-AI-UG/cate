// A workspace's connection as the sidebar shows it: a spinner while it
// connects or reconnects, a warning triangle while something needs the
// person. Whatever the trouble, it is explained and resolved in that
// workspace (its ConnectionBlocker), never in the sidebar or a dialog over
// the app (7.10).

import { AlertTriangle } from 'lucide-react'
import { useConnectionState } from '../../client/connections'
import { Spinner, Tooltip } from '../../kernel/interaction'
import { connectionStatus, folderName, type ConnectionRemedy, type ConnectionState, type ConnectionStatus, type WorkspaceConnection } from '@client/connections'
import { isReconnecting, stopOverlapping } from '@client/workspaces'
import { clientUi, errorMessage } from '@kernel/interaction'
import { tryClientApp } from '../app'
import { runWindowAction } from '../actions/run'
import { closeWorkspace, selectWorkspace } from '../navigation'
import { useUIStore } from '../state/uiStore'
import { useRequiredRuntimeUpdate } from '../workspace/RuntimeMismatch'
import { confirmStop } from '../workspace/stopWorkspace'

/** The connection's state in words; null when connected or there is no
 *  connection. */
export function statusOf(connection: WorkspaceConnection | undefined, state: ConnectionState): ConnectionStatus | null {
  const app = tryClientApp()
  return connection ? connectionStatus(state, { startsRuntime: connection.startsRuntime, version: app?.version ?? '', requiredUpdate: app?.runtimeUpdates.required(connection) }) : null
}

export interface ConnectionAction {
  label: string
  run: () => void
}

function remedyAction(connection: WorkspaceConnection, state: ConnectionState, remedy: ConnectionRemedy): ConnectionAction | null {
  const workspaces = tryClientApp()?.workspaces
  const id = connection.workspaceId
  switch (remedy) {
    // The workspace's card runs the update and says what it ends.
    case 'updateRuntime': return { label: 'Update…', run: () => void selectWorkspace(id) }
    case 'updateApp': return { label: 'Check for Updates…', run: () => runWindowAction('checkForUpdates') }
    case 'retry': return { label: 'Try again', run: () => connection.retryNow() }
    case 'start': return { label: 'Open Workspace', run: () => connection.retryNow() }
    // A paired one asks first.
    case 'close': return { label: 'Close Workspace', run: () => void closeWorkspace(id) }
    case 'pair': {
      const entry = workspaces?.get(id)
      const machine = entry?.kind === 'paired' ? entry.machineName : undefined
      return { label: 'Pair again…', run: () => useUIStore.getState().openJoinInput(machine ? { machine } : {}) }
    }
    case 'stopOverlapping': {
      if (state.kind !== 'refused' || !state.overlaps || !workspaces) return null
      const name = folderName(state.overlaps.root)
      return {
        label: `Stop ${name}`,
        run: () => void stopOverlapping(tryClientApp()!.connections, connection, confirmStop(name))
          .catch((err: unknown) => clientUi().showError(errorMessage(err, `Could not stop ${name}`))),
      }
    }
    case 'openOverlapping': {
      if (state.kind !== 'refused' || !state.overlaps) return null
      const { root } = state.overlaps
      // The running workspace, on the same machine as this one.
      return {
        label: `Open ${folderName(root)}`,
        run: () => void workspaces?.addBeside(id, root).then((entry) => { if (entry) void selectWorkspace(entry.id) }),
      }
    }
  }
}

/** What the person can do about a connection state, main action first. */
export function connectionActions(connection: WorkspaceConnection | undefined, state: ConnectionState): ConnectionAction[] {
  const status = statusOf(connection, state)
  if (!connection || !status) return []
  return status.remedies.map((remedy) => remedyAction(connection, state, remedy)).filter((a): a is ConnectionAction => a !== null)
}

/** The workspace's connection in its sidebar row: a spinner while it
 *  connects or reconnects after a drop (within `RECONNECT_GRACE_MS`), a
 *  warning triangle while something needs the person (its status title on
 *  hover), nothing otherwise. A listed workspace not opened here has no
 *  connection and shows nothing. What is wrong and what to do about it is the
 *  workspace's own card (ConnectionBlocker), once selected. */
export function WorkspaceStatus({ connection }: { connection: WorkspaceConnection | undefined }): JSX.Element | null {
  const state = useConnectionState(connection)
  useRequiredRuntimeUpdate(connection)
  if (!connection) return null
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

/** The connection's trouble as one line (the Availability settings page). Connecting says nothing: it is usually over in a beat. */
export function ConnectionNotice({ connection }: { connection: WorkspaceConnection | undefined }): JSX.Element | null {
  const state = useConnectionState(connection)
  useRequiredRuntimeUpdate(connection)
  const status = statusOf(connection, state)
  if (!status || state.kind === 'connecting') return null
  return (
    <div data-connection-notice className="mx-1.5 mb-1 pl-7 pr-2 text-[12px] text-muted truncate" title={status.message}>
      {status.title}: {status.message}
    </div>
  )
}
