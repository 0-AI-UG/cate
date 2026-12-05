// Asking before a workspace is stopped from outside it (the overlap card, the
// sidebar's background list): what still runs there ends with it.

import { workSummary, type ConfirmStop } from '@client/workspaces'
import { showMessage } from '../../kernel/interaction'

/** The confirmation `stopRunningAt` asks when work would end. */
export function confirmStop(name: string): ConfirmStop {
  return async (work) => (await showMessage({
    type: 'warning',
    message: `Stop ${name}?`,
    detail: `Still running: ${workSummary(work)}. ${work.length === 1 ? 'It ends' : 'They end'} when ${name} stops.`,
    buttons: ['Stop', 'Cancel'],
    defaultId: 1,
    cancelId: 1,
  })) === 0
}
