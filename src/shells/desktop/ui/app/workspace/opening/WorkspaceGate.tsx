// What the place of a shown workspace draws on its way to showing: the
// desktop side of opening a workspace (`client/machines` opening.ts). Its
// windows show only once it is `ready` and the views of its panels are
// loaded; until then the place shows the opening loader or one card: the trust question
// (at once), the runtime update (at once), or the connection's status (after
// a grace, then kept up long enough to read). Once ready, ConnectionBlocker
// covers the windows whenever the connection drops.

import { useCallback, useEffect, useState, useSyncExternalStore, type ReactNode } from 'react'
import { documentStoreFor } from '@client/document'
import { subscribeWorkspacePhase, trustStore, workspacePhaseOf, type WorkspacePhase } from '@client/machines'
import type { ConnectionState, WorkspaceConnection } from '@client/connections'
import { useConnectionState } from '../../../client/connections'
import { panelViewsLoaded, preloadPanelViews } from '../../../client/host/views'
import { tryClientApp } from '../../app'
import { hideWorkspaces, selectWorkspace } from '../../navigation'
import { useUIStore } from '../../state/uiStore'
import { ConnectionBlocker, ConnectionStatusCard, StatusCard, useWorkspaceConnection } from '../ConnectionBlocker'
import { RuntimeMismatchCard, useRequiredRuntimeUpdate, useRuntimeUpdate, useRuntimeUpdateFailure } from '../RuntimeMismatch'
import { useTrustInPlace, WorkspaceTrustCard } from './TrustQuestion'
import { OpeningLoader } from './OpeningLoader'

/** A card for a wait shorter than this never shows. */
const GRACE_MS = 400
/** A card once shown stays up at least this long. */
const MIN_CARD_MS = 300
const noop = () => () => {}

function useWorkspacePhase(workspaceId: string | null): WorkspacePhase {
  const connections = tryClientApp()?.connections
  const subscribe = useCallback(
    (listener: () => void) => (connections && workspaceId ? subscribeWorkspacePhase(connections, workspaceId, listener) : noop()),
    [connections, workspaceId],
  )
  return useSyncExternalStore(
    subscribe,
    () => (connections && workspaceId ? workspacePhaseOf(connections, workspaceId) : 'closed'),
  )
}

const panelTypesOf = (workspaceId: string) => Object.values(documentStoreFor(workspaceId)?.getSnapshot().panels ?? {}).map((record) => record.type)

/** Whether the views of the workspace's panels are loaded, so it shows with
 *  its panels drawn rather than each loading in turn. Loads them once the
 *  workspace is ready. */
function usePanelViewsLoaded(workspaceId: string | null, ready: boolean): boolean {
  const [loaded, setLoaded] = useState(() => !!workspaceId && ready && panelViewsLoaded(panelTypesOf(workspaceId)))
  useEffect(() => {
    if (!workspaceId || !ready || loaded) return
    let alive = true
    void preloadPanelViews(panelTypesOf(workspaceId)).then(() => { if (alive) setLoaded(true) })
    return () => { alive = false }
  }, [workspaceId, ready, loaded])
  return loaded
}

/** Whether the card shows: after `GRACE_MS` while opening (at once when
 *  `immediate`), and once shown for at least `MIN_CARD_MS`. */
function useOpeningCard(opening: boolean, immediate: boolean): boolean {
  const [shownAt, setShownAt] = useState<number | null>(null)
  useEffect(() => {
    if (opening) {
      if (shownAt !== null) return
      if (immediate) { setShownAt(Date.now()); return }
      const timer = setTimeout(() => setShownAt(Date.now()), GRACE_MS)
      return () => clearTimeout(timer)
    }
    if (shownAt === null) return
    const left = shownAt + MIN_CARD_MS - Date.now()
    if (left <= 0) { setShownAt(null); return }
    const timer = setTimeout(() => setShownAt(null), left)
    return () => clearTimeout(timer)
  }, [opening, immediate, shownAt])
  return shownAt !== null || (opening && immediate)
}

/** The workspace's windows (`children`) once it is ready, its opening
 *  surface until then. */
export function WorkspaceGate({ workspaceId, children }: { workspaceId: string | null; children: ReactNode }): JSX.Element {
  const phase = useWorkspacePhase(workspaceId)
  const viewsLoaded = usePanelViewsLoaded(workspaceId, phase === 'ready')
  const connection = useWorkspaceConnection(workspaceId)
  const state = useConnectionState(connection)
  const updating = useRuntimeUpdate(connection?.machine) !== null
  const asking = useSyncExternalStore(trustStore.subscribe, () => !!workspaceId && trustStore.current()?.workspaceId === workspaceId)
  const opening = phase !== 'ready' || !viewsLoaded
  const mismatch = useRequiredRuntimeUpdate(connection?.machine) !== null
  const updateFailure = useRuntimeUpdateFailure(connection?.machine)
  const immediate = mismatch || asking || updating || !!updateFailure || state.kind === 'incompatible' || state.kind === 'refused' || state.kind === 'stopped'
  const card = useOpeningCard(opening, immediate)
  // Plain waiting (connected, loading) is the logo and a line of text, never a card.
  const busy = card && !asking && !mismatch && !updating && !!connection && state.kind === 'connected'
  const workspaceName = (workspaceId && tryClientApp()?.machines.get(workspaceId)?.name) || 'workspace'
  // An overlay hides this place (or covers it in a detached window): the
  // question is the modal then.
  const overlay = useUIStore((s) => s.overlay)
  useTrustInPlace(workspaceId, opening && !overlay)

  if (!opening && !card) return <ConnectionBlocker workspaceId={workspaceId}>{children}</ConnectionBlocker>
  return (
    <div className="h-full overflow-y-auto" data-workspace-opening>
      <div className="flex min-h-full flex-col items-center justify-center gap-5 px-4 py-6">
        {!asking && (!card || busy) && <OpeningLoader label={busy ? `Opening ${workspaceName}` : undefined} />}
        {card && !busy && workspaceId && (asking
          ? <WorkspaceTrustCard workspaceId={workspaceId} />
          : (
            <div data-connection-blocker className="flex w-full justify-center">
              {(mismatch || updating) && connection
                ? <RuntimeMismatchCard connection={connection.machine} />
                : <OpeningStatus workspaceId={workspaceId} connection={connection} state={state} />}
            </div>
          ))}
      </div>
    </div>
  )
}

/** The card while the workspace is not ready: the connection's status, or
 *  that it is not open here (connected and loading is the logo, above). */
function OpeningStatus({ workspaceId, connection, state }: { workspaceId: string; connection: WorkspaceConnection | undefined; state: ConnectionState }): JSX.Element {
  if (!connection || state.kind === 'closed') {
    return (
      <StatusCard
        title="Not open"
        message="This workspace is not open in this window."
        actions={[
          { label: 'Open', run: () => void selectWorkspace(workspaceId) },
          { label: 'Hide on This Device', run: () => void hideWorkspaces([workspaceId]) },
        ]}
      />
    )
  }
  return <ConnectionStatusCard workspaceId={workspaceId} connection={connection} state={state} />
}
