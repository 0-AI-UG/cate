// How far the runtime installs the shell runs are (this device's, or one on
// a machine over SSH or WSL), as a bar with what happens and how many MB:
// the connecting cover and the folder dialog of a machine show it.

import { useSyncExternalStore } from 'react'
import { ProgressBar } from '../../kernel/interaction'
import type { RuntimeInstallProgress } from '@runtime/daemon/contract'
import { THIS_MACHINE } from '@client/machines'
import { desktopPort, type InstallProgressEvent } from '../desktop'

const current = new Map<string, RuntimeInstallProgress>()
/** Targets an event was heard for: newer than the snapshot, ended or not. */
const heard = new Set<string>()
const listeners = new Set<() => void>()
let started = false

function apply(event: InstallProgressEvent): void {
  if (event.progress) current.set(event.target, event.progress)
  else current.delete(event.target)
  for (const listener of [...listeners]) listener()
}

/** Follows the shell's installs from the first use on; an install already
 *  running is asked for once. */
function start(): void {
  const port = desktopPort()
  if (started || !port) return
  started = true
  port.onInstallProgress((event) => {
    heard.add(event.target)
    apply(event)
  })
  port.installs().then((events) => {
    // Something heard meanwhile is newer, an end too.
    for (const event of events) if (!heard.has(event.target)) apply(event)
  }, () => {})
}

function subscribe(listener: () => void): () => void {
  start()
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

/** The install running for `target` (`local`, or a `machineKey`), if any. */
export function useInstallProgress(target: string | null): RuntimeInstallProgress | null {
  return useSyncExternalStore(subscribe, () => (target ? current.get(target) ?? null : null))
}

/** Which install the connection to a machine waits for. */
export const installTargetOf = (machine: string): string => (machine === THIS_MACHINE ? 'local' : machine)

const mb = (bytes: number) => (bytes / 1_000_000).toFixed(1)

/** What the install does now, in words, how far (null: not known) and the
 *  figures. `where` names another machine; omitted for this device. */
export function describeInstall(progress: RuntimeInstallProgress, where?: string): { label: string; value: number | null; detail: string | null } {
  if (progress.phase === 'install') return { label: where ? `Installing Cate on ${where}` : 'Installing Cate', value: null, detail: null }
  const label = progress.phase === 'upload' ? `Sending Cate to ${where ?? 'the computer'}` : 'Downloading Cate'
  const { received, total } = progress
  return {
    label,
    value: total ? received / total : null,
    detail: total ? `${mb(received)} of ${mb(total)} MB` : `${mb(received)} MB`,
  }
}

export function InstallProgressView({ progress, where }: { progress: RuntimeInstallProgress; where?: string }): JSX.Element {
  const { label, value, detail } = describeInstall(progress, where)
  return (
    <div role="status" className="flex flex-col gap-2.5 py-2" data-install-progress={progress.phase}>
      <span className="text-[12px] text-secondary">{label}</span>
      <ProgressBar value={value} label={label} className="!h-1 !bg-surface-3" />
      <div className="flex items-center justify-between gap-3 text-[11px] tabular-nums text-muted">
        <span>{detail ?? 'Finishing setup'}</span>
        {value !== null && <span>{Math.round(Math.max(0, Math.min(1, value)) * 100)}%</span>}
      </div>
    </div>
  )
}
