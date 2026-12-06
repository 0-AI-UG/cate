// A workspace's connection as the sidebar shows it: a spinner while a
// workspace in use connects or reconnects, and a word or two on why a listed
// one is not available (`workspacePlacement`). Whatever the trouble, it is
// explained and resolved in that workspace (its ConnectionBlocker), never in
// the sidebar or a dialog over the app (7.10).

import { useSyncExternalStore } from 'react'
import { useConnectionState } from '../../client/connections'
import { Spinner } from '../../kernel/interaction'
import { connectionStatus, folderName, type ConnectionRemedy, type ConnectionState, type ConnectionStatus, type WorkspaceConnection } from '@client/connections'
import { isReconnecting, stopOverlapping, type WorkspaceEntry } from '@client/workspaces'
import { clientUi, errorMessage } from '@kernel/interaction'
import { tryClientApp } from '../app'
import { runWindowAction } from '../actions/run'
import { closeWorkspace, selectWorkspace } from '../navigation'
import { useUIStore } from '../state/uiStore'
import { useRequiredRuntimeUpdate } from '../workspace/RuntimeMismatch'
import { confirmStop } from '../workspace/stopWorkspace'

const noop = () => () => {}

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

/** A workspace in use that is not connected yet: connecting, or reconnecting
 *  after a drop (within `RECONNECT_GRACE_MS`). A spinner, nothing otherwise;
 *  what is wrong is the workspace's own card (ConnectionBlocker). */
export function WorkspaceProgress({ connection }: { connection: WorkspaceConnection | undefined }): JSX.Element | null {
  const state = useConnectionState(connection)
  const update = useRequiredRuntimeUpdate(connection)
  if (connection && state.kind === 'connected' && update) {
    const title = statusOf(connection, state)?.title ?? 'Update needed'
    return <span className="max-w-32 shrink-0 truncate text-[11px] text-muted" data-connection-status="update" aria-label={title}>{title}</span>
  }
  if (!connection || (state.kind !== 'connecting' && !isReconnecting(state))) return null
  const label = state.kind === 'connecting' ? 'Connecting' : 'Reconnecting'
  return (
    <span className="flex h-4 w-4 flex-shrink-0 items-center justify-center text-muted" data-connection-status={state.kind}>
      <Spinner size={12} label={label} />
    </span>
  )
}

/** Why a listed workspace is not available, in a word or two: the title of
 *  its status (`connectionStatus`), or, without a connection here, whether it
 *  runs. The message and the remedies are the workspace's card, once opened. */
export function unavailableReason(entry: WorkspaceEntry, connection: WorkspaceConnection | undefined, running: boolean): string {
  if (!connection) {
    if (entry.kind !== 'local') return 'Not connected'
    return running ? 'Running, not open' : 'Stopped'
  }
  return statusOf(connection, connection.state)?.title ?? 'Not connected'
}

export function UnavailableReason({ entry, connection }: { entry: WorkspaceEntry; connection: WorkspaceConnection | undefined }): JSX.Element {
  useConnectionState(connection)
  useRequiredRuntimeUpdate(connection)
  const background = tryClientApp()?.background
  const running = useSyncExternalStore(background?.subscribe ?? noop, () => entry.kind === 'local' && !!background?.isRunning(entry.root))
  const reason = unavailableReason(entry, connection, running)
  return (
    <span className="max-w-32 shrink-0 truncate text-[11px] text-muted" data-connection-status={connection?.state.kind ?? 'none'} aria-label={reason}>
      {reason}
    </span>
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
