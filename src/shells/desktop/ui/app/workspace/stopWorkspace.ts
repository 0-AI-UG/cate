// The one question before a workspace is stopped (its Availability settings,
// the overlap card, the sidebar's background list): what still runs there
// ends with it.

import { stopWarning, type ConfirmStop } from '@client/workspaces'
import { showMessage } from '../../kernel/interaction'

/** The confirmation `stopConnected` asks when work would end. `startsAgain`:
 *  this device can start it again (false for a paired workspace). */
export function confirmStop(name: string, startsAgain = true): ConfirmStop {
  return async (work) => (await showMessage({
    type: 'warning',
    ...stopWarning(name, work, startsAgain),
    buttons: ['Stop', 'Cancel'],
    defaultId: 1,
    cancelId: 1,
  })) === 0
}
