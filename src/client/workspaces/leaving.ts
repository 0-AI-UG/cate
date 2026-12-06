// What closing workspaces or quitting would end (architecture 7.4). Every
// runtime decides for itself whether it stops once this device leaves
// (`runtime.whenLeft`: its `keepRunningWhile`, other devices, keep-awake
// requests), wherever it runs; the client only collects the answers of the
// workspaces it is connected to, so a shell can warn before work ends.

import type { WorkspaceConnection, WorkspaceConnections } from '@client/connections'
import type { RunningWork } from '@runtime/daemon/contract'
import type { WorkspaceList } from './workspaceList'

/** A workspace that stops once this device leaves it, with work that ends. */
export interface StoppingWorkspace {
  workspaceId: string
  name: string
  work: RunningWork[]
  /** This client can start it again (on its own machine, or through the
   *  machine's bridge); a paired device cannot. */
  startsAgain: boolean
}

/** How long a runtime has to answer before it is left without a warning. */
const ASK_MS = 2000

/** The runtime's answer to `runtime.whenLeft`, or null when it is not
 *  connected or does not answer in time. */
async function whenLeft(connection: WorkspaceConnection) {
  if (connection.state.kind !== 'connected') return null
  let timer: ReturnType<typeof setTimeout> | undefined
  const outcome = await Promise.race([
    connection.runtime.runtime.whenLeft().catch(() => null),
    new Promise<null>((resolve) => { timer = setTimeout(() => resolve(null), ASK_MS) }),
  ])
  clearTimeout(timer)
  return outcome
}

async function ask(connection: WorkspaceConnection): Promise<RunningWork[] | null> {
  const outcome = await whenLeft(connection)
  return outcome?.stops && outcome.work.length > 0 ? outcome.work : null
}

/** Of the workspaces `ids` (default: every connected one), those that stop
 *  once this device leaves them while work runs, in the order given. */
export async function stoppingWorkspaces(
  workspaces: WorkspaceList,
  connections: WorkspaceConnections,
  ids: readonly string[] = connections.getSnapshot().map((c) => c.workspaceId),
): Promise<StoppingWorkspace[]> {
  const found = await Promise.all([...new Set(ids)].map(async (workspaceId): Promise<StoppingWorkspace | null> => {
    const connection = connections.get(workspaceId)
    const work = connection ? await ask(connection) : null
    if (!connection || !work) return null
    const name = workspaces.get(workspaceId)?.name ?? workspaceId
    return { workspaceId, name, work, startsAgain: connection.startsRuntime }
  }))
  return found.filter((w): w is StoppingWorkspace => w !== null)
}

/** The question to ask before this device leaves the workspaces `ids`
 *  (closing them, or quitting), or null when leaving stops no running work.
 *  Every shell asks it the same way before closing. */
export async function closeWarning(
  workspaces: WorkspaceList,
  connections: WorkspaceConnections,
  ids: readonly string[],
  verb: 'close' | 'quit' = 'close',
): Promise<{ message: string; detail: string } | null> {
  const stopping = await stoppingWorkspaces(workspaces, connections, ids)
  return stopping.length > 0 ? stoppingWarning(stopping, verb) : null
}

/** The question before stopping `name` for everyone, in words every shell
 *  can show: what still runs there ends with it, and who can start it again. */
export function stopWarning(name: string, work: readonly RunningWork[], startsAgain: boolean): { message: string; detail: string } {
  const ends = work.length === 0 ? 'Its terminals and agents end' : work.length === 1 ? 'It ends' : 'They end'
  return {
    message: `Stop ${name}?`,
    detail: [
      ...(work.length > 0 ? [`Still running: ${workSummary(work)}.`] : []),
      `${ends} for everyone in the workspace.`,
      ...(startsAgain ? [] : ['Only its own machine can start it again.']),
    ].join(' '),
  }
}

/** The question before stopping the connected workspace `workspaceId`. */
export async function stopWorkspaceWarning(
  workspaces: WorkspaceList,
  connections: WorkspaceConnections,
  workspaceId: string,
): Promise<{ message: string; detail: string }> {
  const connection = connections.get(workspaceId)
  const outcome = connection ? await whenLeft(connection) : null
  return stopWarning(workspaces.get(workspaceId)?.name ?? workspaceId, outcome?.work ?? [], connection?.startsRuntime ?? false)
}

/** "Claude, npm and 2 more". */
export function workSummary(work: readonly RunningWork[], max = 3): string {
  const labels = work.map((w) => w.label)
  if (labels.length <= max) return labels.length > 1 ? `${labels.slice(0, -1).join(', ')} and ${labels[labels.length - 1]}` : labels[0] ?? ''
  return `${labels.slice(0, max).join(', ')} and ${labels.length - max} more`
}

/** The warning before leaving `stopping`, in words every shell can show:
 *  `verb` is what the person does (close the workspaces, quit the app). */
export function stoppingWarning(stopping: readonly StoppingWorkspace[], verb: 'close' | 'quit'): { message: string; detail: string } {
  const one = stopping.length === 1 ? stopping[0] : null
  const message = one
    ? `${verb === 'quit' ? 'Quitting' : 'Closing'} stops ${one.name}. Stop it now?`
    : `${verb === 'quit' ? 'Quitting' : 'Closing'} stops ${stopping.length} workspaces. Stop them now?`
  const lines = one ? [`Still running: ${workSummary(one.work)}.`] : ['Still running:', ...stopping.map((w) => `${w.name}: ${workSummary(w.work)}`)]
  const remote = stopping.filter((w) => !w.startsAgain)
  const notes = [
    one ? 'It ends with the workspace.' : 'It ends with them.',
    ...(remote.length > 0 ? [`${remote.map((w) => w.name).join(', ')} can only be started again on ${remote.length === 1 ? 'its' : 'their'} own machine.`] : []),
    'To keep a workspace running after you close it, change "After closing" in its Availability settings.',
  ]
  return { message, detail: [...lines, '', ...notes].join('\n') }
}
