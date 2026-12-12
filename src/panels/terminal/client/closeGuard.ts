// Closing a terminal with a running program asks first (architecture 11.2
// rule 6). The session decides whether a program runs (`prepareClose`
// fails `dirty`); each shell only draws the question. `cate panel close`
// gets the same `dirty` and passes `discard` itself.

import { sessionCloseGuard } from '@client/host'
import { clientUi } from '@kernel/interaction'
import { RpcError } from '@kernel/rpc/contract'
import type { TerminalSnapshot } from '../contract'

declare module '@kernel/interaction/contract' {
  interface ClientUi {
    /** A program runs in the terminal `panelTitle`: close it anyway? */
    confirmCloseTerminal(request: { processName: string | null; panelTitle: string }): Promise<'close' | 'cancel'>
  }
}

/** A running program closes only with the person's answer, which the
 *  removal carries as `discard`. */
export const terminalCloseGuard = sessionCloseGuard<TerminalSnapshot>(async ({ record }, blocker) => {
  const data = blocker.data as { processName?: unknown } | undefined
  const processName = typeof data?.processName === 'string' && data.processName ? data.processName : null
  const answer = await clientUi().confirmCloseTerminal({ processName, panelTitle: record.title })
  return answer === 'close' ? 'discard' : false
}, ({ status, activity }) => status === 'running' && activity.type === 'running'
  ? new RpcError('dirty', 'A program is running', { processName: activity.processName })
  : null)
