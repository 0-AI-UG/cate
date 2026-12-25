// The card for a machine that runs another version of Cate. The client
// core runs the update (`RuntimeUpdates`: updating an unused machine without
// asking, the update itself, its progress and the restart); this card draws
// it: the question when the machine is older and in use (updating ends the
// terminals and running agents of all its workspaces), "update Cate" when it
// is newer, and the update's progress until it answers again.
//
// It is the ConnectionBlocker card of a workspace on that machine: it covers
// that workspace only, never the app (the sidebar and other machines'
// workspaces stay usable).

import { useId, useSyncExternalStore } from 'react'
import { ListRow, ModalCard, ProgressBar, Spinner, COMPACT_DIALOG_WIDTH, useListNavigation } from '../../kernel/interaction'
import { runtimeMismatch, type RuntimeMismatch, type RuntimeUpdateRun, type MachineConnection } from '@client/connections'
import { useConnectionState } from '../../client/connections'
import { tryClientApp } from '../app'
import { runWindowAction } from '../actions/run'
import { describeInstall } from './installProgress'
import { runningOn } from './stopWorkspace'

const noop = () => () => {}

/** The update this client runs on `connection`, if any. */
export function useRuntimeUpdate(connection: MachineConnection | undefined): RuntimeUpdateRun | null {
  const updates = tryClientApp()?.runtimeUpdates
  return useSyncExternalStore(updates?.subscribe ?? noop, () => (connection && updates ? updates.run(connection) : null))
}

export function useRuntimeUpdateFailure(connection: MachineConnection | undefined): string | null {
  const updates = tryClientApp()?.runtimeUpdates
  return useSyncExternalStore(updates?.subscribe ?? noop, () => (connection && updates ? updates.failure(connection) : null))
}

/** The core decides whether this machine requires an update. */
export function useRequiredRuntimeUpdate(connection: MachineConnection | undefined): RuntimeMismatch | null {
  const state = useConnectionState(connection)
  const app = tryClientApp()
  const updates = app?.runtimeUpdates
  const required = useSyncExternalStore(updates?.subscribe ?? noop, () => (connection && updates ? updates.required(connection) : null))
  return required ?? runtimeMismatch(state, app?.version ?? '')
}

/** The card while an update runs: what it does, and a bar. */
function UpdateProgressCard({ run }: { run: RuntimeUpdateRun }): JSX.Element {
  const progress = run.phase === 'installing' ? run.progress : null
  // The figures are an install's, as every runtime install shows them.
  const { value: fraction, detail } = progress ? describeInstall(progress) : { value: null, detail: null }
  const label = run.phase === 'restarting'
    ? 'Restarting Cate there'
    : progress?.phase === 'download'
      ? 'Downloading the update'
      : progress?.phase === 'install' ? 'Installing the update' : 'Updating Cate'
  return (
    <ModalCard icon={<Spinner size={16} />} title={<span role="status">{label}</span>} wrapTitle showClose={false} bodyClassName="flex flex-col gap-2 px-4 pb-3 pt-2">
      <ProgressBar value={fraction} label={label} />
      {detail && <p className="m-0 text-[12px] text-muted">{detail}</p>}
    </ModalCard>
  )
}

export function RuntimeMismatchCard({ connection }: { connection: MachineConnection }): JSX.Element | null {
  const run = useRuntimeUpdate(connection)
  const mismatch = useRequiredRuntimeUpdate(connection)
  const error = useRuntimeUpdateFailure(connection)
  const app = tryClientApp()
  if (!run && (!mismatch || !app)) return null

  const name = app?.machines.machine(connection.key)?.name ?? 'The computer'
  return (
    <div className="min-w-0 max-w-[92%]" style={{ width: COMPACT_DIALOG_WIDTH }}>
      {run ? <UpdateProgressCard run={run} /> : mismatch && app && (
        <UpdatePrompt mismatch={mismatch} name={name} running={runningOn(connection.key)} error={error} updateRuntime={() => void app.runtimeUpdates.update(connection)} />
      )}
    </div>
  )
}

function UpdatePrompt({ mismatch, name, running, error, updateRuntime }: {
  mismatch: RuntimeMismatch
  name: string
  /** What the update ends there, workspace by workspace. */
  running: readonly string[]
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
      title={updateApp ? 'Update Cate' : `Update Cate on ${name}`}
      wrapTitle
      showClose={false}
      hints={nav.hints}
      bodyClassName="min-h-0 overflow-auto px-1.5 pb-1.5 pt-0.5"
    >
      <div className="flex flex-col gap-1 px-2.5 pb-2.5 pt-1 text-[12px] leading-relaxed">
        <p className="break-words font-mono text-muted">
          <span className="sr-only">Current version: </span>{from} → <span className="sr-only">Update version: </span>{to}
        </p>
        {!updateApp && <p id={consequenceId} className="mt-1 text-secondary">This stops the terminals and running agents of every workspace on it, for everyone.</p>}
        {!updateApp && running.map((line) => <p key={line} className="break-words text-muted">{line}</p>)}
        {error && <p role="alert" className="mt-1 break-words text-danger">{error}</p>}
      </div>
      <div role="listbox" aria-label={updateApp ? 'Update Cate' : 'Update'} className="outline-none" tabIndex={0} autoFocus onKeyDown={nav.onKeyDown}>
        <ListRow
          {...nav.rowProps(0)}
          label={updateApp ? 'Check for updates…' : 'Update and restart'}
          aria-describedby={updateApp ? undefined : consequenceId}
        />
      </div>
    </ModalCard>
  )
}
