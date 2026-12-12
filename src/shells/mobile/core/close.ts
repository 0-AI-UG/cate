// Mobile views register the same close guards the shared host runs for
// tabs and canvas descendants. The person's answer travels as `discard`.
import { registerPanelCloseGuard, type CloseGuard } from '@client/host'
import { clientUi } from '@kernel/interaction'
import { isRpcError } from '@kernel/rpc/contract'
import type { SessionHandle } from '@client/connections'
import { terminalCloseGuard } from '@panels/terminal/client'
import type { TerminalSnapshot } from '@panels/terminal/contract'

/** The session's snapshot once it has one, or null after two seconds. */
function firstSnapshot(session: SessionHandle): Promise<TerminalSnapshot | null> {
  const current = () => (session.getSnapshot()?.snapshot as TerminalSnapshot | undefined) ?? null
  if (current()) return Promise.resolve(current())
  return new Promise((resolve) => {
    const finish = () => { clearTimeout(timer); off(); resolve(current()) }
    const timer = setTimeout(finish, 2000)
    const off = session.subscribe(() => { if (current()) finish() })
  })
}

/** The shared guard, except on a compatible runtime of an earlier release
 *  (a computer still on 2.1.3): that one does not know `prepareClose`, so
 *  the session's snapshot says whether a program runs. */
export const mobileTerminalCloseGuard: CloseGuard = async (context) => {
  const { session, record } = context
  if (!session) return terminalCloseGuard(context)
  let unknownOp = false
  const answer = await terminalCloseGuard({
    ...context,
    session: {
      ...session,
      send: (op) => session.send(op).catch((err: unknown) => {
        unknownOp = isRpcError(err, 'rejected')
        throw err
      }),
    },
  })
  if (!unknownOp) return answer
  const snapshot = await firstSnapshot(session)
  if (snapshot?.status !== 'running' || snapshot.activity.type !== 'running') return true
  const choice = await clientUi().confirmCloseTerminal({ processName: snapshot.activity.processName, panelTitle: record.title })
  return choice === 'close' ? 'discard' : false
}

export function installMobileCloseGuards(): () => void {
  return registerPanelCloseGuard('terminal', mobileTerminalCloseGuard)
}
