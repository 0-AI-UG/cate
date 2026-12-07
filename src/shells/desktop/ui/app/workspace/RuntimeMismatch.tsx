// The workspace's card for a runtime of another version (7.10). The client
// core runs the update (`RuntimeUpdates`: updating an unused runtime without
// asking, the update itself, its progress and the restart); this card draws
// it: the question when the runtime is older and in use (updating ends its
// terminals and running agents), "update Cate" when the runtime is newer,
// and the update's progress until the runtime answers again.
//
// It is the incompatible workspace's ConnectionBlocker card: it covers that
// workspace only, never the app (the sidebar and other workspaces stay
// usable).

import { useId, useSyncExternalStore } from 'react'
import { ListRow, ModalCard, ProgressBar, Spinner, COMPACT_DIALOG_WIDTH, useListNavigation } from '../../kernel/interaction'
import { runtimeMismatch, type RuntimeMismatch, type RuntimeUpdateRun, type WorkspaceConnection } from '@client/connections'
import { useConnectionState } from '../../client/connections'
import { tryClientApp } from '../app'
import { runWindowAction } from '../actions/run'

const noop = () => () => {}

/** The update this client runs on `connection`, if any. */
export function useRuntimeUpdate(connection: WorkspaceConnection | undefined): RuntimeUpdateRun | null {
  const updates = tryClientApp()?.runtimeUpdates
  return useSyncExternalStore(updates?.subscribe ?? noop, () => (connection && updates ? updates.run(connection) : null))
}

export function useRuntimeUpdateFailure(connection: WorkspaceConnection | undefined): string | null {
  const updates = tryClientApp()?.runtimeUpdates
  return useSyncExternalStore(updates?.subscribe ?? noop, () => (connection && updates ? updates.failure(connection) : null))
}

/** The core decides whether this workspace requires an update. */
export function useRequiredRuntimeUpdate(connection: WorkspaceConnection | undefined): RuntimeMismatch | null {
  const state = useConnectionState(connection)
  const app = tryClientApp()
  const updates = app?.runtimeUpdates
  const required = useSyncExternalStore(updates?.subscribe ?? noop, () => (connection && updates ? updates.required(connection) : null))
  return required ?? runtimeMismatch(state, app?.version ?? '')
}

const mb = (bytes: number) => (bytes / 1_000_000).toFixed(1)

/** The card while an update runs: what it does, and a bar. */
function UpdateProgressCard({ run }: { run: RuntimeUpdateRun }): JSX.Element {
  const progress = run.phase === 'installing' ? run.progress : null
  const fraction = progress?.phase === 'download' && progress.total ? progress.received / progress.total : null
  const label = run.phase === 'restarting'
    ? 'Reopening the workspace'
    : progress?.phase === 'download'
      ? 'Downloading workspace update'
      : progress?.phase === 'install' ? 'Installing workspace update' : 'Updating the workspace'
  const detail = progress?.phase === 'download'
    ? (progress.total ? `${mb(progress.received)} of ${mb(progress.total)} MB` : `${mb(progress.received)} MB downloaded`)
    : null
  return (
    <ModalCard icon={<Spinner size={16} />} title={<span role="status">{label}</span>} wrapTitle showClose={false} bodyClassName="flex flex-col gap-2 px-4 pb-3 pt-2">
      <ProgressBar value={fraction} label={label} />
      {detail && <p className="m-0 text-[12px] text-muted">{detail}</p>}
    </ModalCard>
  )
}

export function RuntimeMismatchCard({ connection }: { connection: WorkspaceConnection }): JSX.Element | null {
  const run = useRuntimeUpdate(connection)
  const mismatch = useRequiredRuntimeUpdate(connection)
  const error = useRuntimeUpdateFailure(connection)
  const app = tryClientApp()
  if (!run && (!mismatch || !app)) return null

  const name = app?.workspaces.get(connection.workspaceId)?.name ?? connection.workspaceId
  return (
    <div className="min-w-0 max-w-[92%]" style={{ width: COMPACT_DIALOG_WIDTH }}>
      {run ? <UpdateProgressCard run={run} /> : mismatch && app && (
        <UpdatePrompt mismatch={mismatch} name={name} error={error} updateRuntime={() => void app.runtimeUpdates.update(connection)} />
      )}
    </div>
  )
}

function UpdatePrompt({ mismatch, name, error, updateRuntime }: {
  mismatch: RuntimeMismatch
  name: string
  error: string | null
  updateRuntime(): void
}): JSX.Element {
  const consequenceId = useId()
  const updateApp = mismatch.update === 'app'
  const from = updateApp ? mismatch.appVersion : mismatch.runtimeVersion
  const to = updateApp ? mismatch.runtimeVersion : mismatch.appVersion
  const nav = useListNavigation({
    count: 1,
    pickLabel: updateApp ? 'Check for updates' : 'Update',
    onPick: () => { if (updateApp) runWindowAction('checkForUpdates'); else updateRuntime() },
  })
  return (
    <ModalCard
      title={updateApp ? 'Update Cate' : 'Update workspace runtime'}
      wrapTitle
      showClose={false}
      hints={nav.hints}
      footer="Other workspaces stay usable"
      bodyClassName="min-h-0 overflow-auto px-1.5 pb-1.5 pt-0.5"
    >
      <div className="flex flex-col gap-1 px-2.5 pb-2.5 pt-1 text-[12px] leading-relaxed">
        <p className="break-words font-medium text-secondary">{name}</p>
        <p className="break-words font-mono text-muted">
          <span className="sr-only">Current version: </span>{from} → <span className="sr-only">Update version: </span>{to}
        </p>
        {!updateApp && <p id={consequenceId} className="mt-1 text-secondary">This stops the workspace’s terminals and running agents for everyone.</p>}
        {error && <p role="alert" className="mt-1 break-words text-danger">{error}</p>}
      </div>
      <div role="listbox" aria-label={updateApp ? 'Update Cate' : 'Workspace update'} className="outline-none" tabIndex={0} autoFocus onKeyDown={nav.onKeyDown}>
        <ListRow
          {...nav.rowProps(0)}
          label={updateApp ? 'Check for updates…' : 'Update and restart'}
          aria-describedby={updateApp ? undefined : consequenceId}
        />
      </div>
    </ModalCard>
  )
}
