// What stopping ends: the one question before a workspace is stopped (its
// row, the overlap card, the sidebar's background list), and what a whole
// machine runs, which an update of it ends.

import { stopWarning, workSummary, type ConfirmStop } from '@client/machines'
import { showMessage } from '../../kernel/interaction'
import { tryClientApp } from '../app'

/** What runs on a machine now, a line for each workspace. */
export function runningOn(machine: string): string[] {
  return (tryClientApp()?.machines.getSnapshot().recent ?? [])
    .filter((entry) => entry.machine === machine && entry.work.length > 0)
    .map((entry) => `${entry.name}: ${workSummary(entry.work)}`)
}

export function confirmStop(name: string): ConfirmStop {
  return async (work) => (await showMessage({
    type: 'warning',
    ...stopWarning(name, work),
    buttons: ['Stop', 'Cancel'],
    defaultId: 1,
    cancelId: 1,
  })) === 0
}
