// What leaving or stopping workspaces would end. Every machine decides for
// itself whether a workspace closes once this device leaves it
// (`workspaces.whenLeft`: other devices, keep-awake requests, a server); the
// client only collects the answers, so a shell can warn before work ends.

import { folderName, overlapWords, type Connections, type WorkspaceConnection } from '@client/connections'
import { nestedRefusalOf, type RunningWork } from '@runtime/workspaces/contract'
import { machineOf, workspaceIdOn } from './address'
import type { MachineList } from './machineList'

/** A workspace that closes once this device leaves it, with work that ends. */
export interface StoppingWorkspace {
  workspaceId: string
  name: string
  work: RunningWork[]
}

/** Asked before stopping a workspace whose work would end; true to stop. */
export type ConfirmStop = (work: RunningWork[]) => Promise<boolean>

/** How long a machine has to answer before it is left without a warning. */
const ASK_MS = 2000

async function inTime<T>(answer: Promise<T>): Promise<T | null> {
  let timer: ReturnType<typeof setTimeout> | undefined
  const result = await Promise.race([
    answer.catch(() => null),
    new Promise<null>((resolve) => { timer = setTimeout(() => resolve(null), ASK_MS) }),
  ])
  clearTimeout(timer)
  return result
}

/** Of the workspaces `ids` (default: every one open in this client, on
 *  whatever machine), those that close once this device leaves them while work
 *  runs, in the order given. */
export async function stoppingWorkspaces(
  machines: Pick<MachineList, 'get'>,
  connections: Pick<Connections, 'get' | 'getSnapshot'>,
  ids: readonly string[] = connections.getSnapshot().map((c) => c.workspaceId),
): Promise<StoppingWorkspace[]> {
  const found = await Promise.all([...new Set(ids)].map(async (workspaceId): Promise<StoppingWorkspace[]> => {
    const connection = connections.get(workspaceId)
    if (connection?.state.kind !== 'connected') return []
    const outcome = await inTime(connection.machine.api.workspaces.whenLeft({ id: connection.idOnMachine }))
    if (!outcome?.stops || outcome.work.length === 0) return []
    return [{ workspaceId, name: machines.get(workspaceId)?.name ?? workspaceId, work: outcome.work }]
  }))
  return found.flat()
}

/** The question to ask before this device leaves the workspaces `ids`, or
 *  null when leaving ends no running work. */
export async function closeWarning(
  machines: Pick<MachineList, 'get'>,
  connections: Pick<Connections, 'get' | 'getSnapshot'>,
  ids: readonly string[],
): Promise<{ message: string; detail: string } | null> {
  const stopping = await stoppingWorkspaces(machines, connections, ids)
  return stopping.length > 0 ? stoppingWarning(stopping, 'close') : null
}

/** The question before this device forgets a machine, with the work that ends
 *  because this device leaves the workspaces it has open there. */
export async function forgetWarning(
  machines: Pick<MachineList, 'get' | 'machine'>,
  connections: Pick<Connections, 'get' | 'getSnapshot'>,
  machine: string,
): Promise<{ message: string; detail: string }> {
  const open = connections.getSnapshot().map((c) => c.workspaceId).filter((id) => machineOf(id) === machine)
  const stopping = await stoppingWorkspaces(machines, connections, open)
  const known = machines.machine(machine)
  const ends = stopping.length > 0 ? stoppingWarning(stopping, 'forget') : null
  return {
    message: `Forget ${known?.name ?? 'the computer'}?`,
    detail: [
      ...(ends ? [`${ends.message}.`, ends.detail, ''] : []),
      `Its workspaces stay on it.${known?.kind === 'paired' ? ' Connecting to it again needs a new code from it.' : ''}`,
    ].join('\n'),
  }
}

/** The question before workspaces are taken off their machine's list: it also
 *  ends what runs there. */
export async function removeWarning(machines: Pick<MachineList, 'get' | 'machine' | 'work'>, ids: readonly string[]): Promise<{ message: string; detail: string }> {
  const removing = await Promise.all(ids.map(async (id) => {
    const entry = machines.get(id)
    return { id, name: entry?.name ?? 'the workspace', work: await inTime(machines.work(id)) ?? entry?.work ?? [] }
  }))
  if (removing.length === 1) {
    const [{ id, name, work }] = removing
    return {
      message: `Remove ${name} from ${machines.machine(machineOf(id))?.name ?? 'its computer'}?`,
      detail: [
        ...(work.length > 0 ? [`Still running: ${workSummary(work)}. Removing it ends that.`] : []),
        'It is removed for every device. Its files stay where they are.',
      ].join(' '),
    }
  }
  const running = removing.filter(({ work }) => work.length > 0)
  return {
    message: `Remove ${removing.length} workspaces?`,
    detail: [
      ...(running.length > 0 ? ['Removing them ends what still runs:', ...running.map(({ name, work }) => `${name}: ${workSummary(work)}`), ''] : []),
      'They are removed for every device. Their files stay where they are.',
    ].join('\n'),
  }
}

/** Closes a workspace for everyone, open in this client or not, asking
 *  `confirm` first when work would end. Resolves once it is closed; false when
 *  the person kept it. */
export async function stopWorkspace(machines: Pick<MachineList, 'work' | 'stop'>, workspaceId: string, confirm: ConfirmStop): Promise<boolean> {
  const work = await machines.work(workspaceId).catch(() => [])
  if (work.length > 0 && !(await confirm(work))) return false
  await machines.stop(workspaceId)
  return true
}

/** The open workspace a refused one overlaps (its folder contains it or lies
 *  inside it), or null. */
export function overlappedWorkspace(connection: Pick<WorkspaceConnection, 'state' | 'machine'>): string | null {
  const { state } = connection
  return state.kind === 'refused' && state.overlaps ? workspaceIdOn(connection.machine.key, state.overlaps.id) : null
}

/** The open workspace a folder could not be added for, because they overlap,
 *  with what to say about it. */
export interface Overlap {
  workspaceId: string
  name: string
  /** The folder lies inside it, so opening that one instead helps. */
  inside: boolean
  title: string
  message: string
}

/** The overlap `MachineList.addFolder` on `machine` failed for, or null when
 *  it failed for another reason. */
export function overlapOf(error: unknown, machine: string): Overlap | null {
  const nested = nestedRefusalOf((error as { data?: unknown } | null | undefined)?.data)
  if (!nested) return null
  return { workspaceId: workspaceIdOn(machine, nested.id), name: folderName(nested.root), inside: nested.inside, ...overlapWords(nested) }
}

/** Stops the workspace a refused one overlaps (`stopWorkspace`), then opens
 *  the refused one. False when there is nothing to stop or the person kept
 *  it. */
export async function stopOverlapping(machines: Pick<MachineList, 'work' | 'stop'>, connection: WorkspaceConnection, confirm: ConfirmStop): Promise<boolean> {
  const other = overlappedWorkspace(connection)
  if (!other || !await stopWorkspace(machines, other, confirm)) return false
  connection.retryNow()
  return true
}

/** The question before stopping `name` for everyone: what still runs there
 *  ends with it. */
export function stopWarning(name: string, work: readonly RunningWork[]): { message: string; detail: string } {
  const ends = work.length === 0 ? 'Its terminals and agents end' : work.length === 1 ? 'It ends' : 'They end'
  return {
    message: `Stop ${name}?`,
    detail: [
      ...(work.length > 0 ? [`Still running: ${workSummary(work)}.`] : []),
      `${ends} for everyone in the workspace.`,
    ].join(' '),
  }
}

/** The question before stopping the workspace `workspaceId`. */
export async function stopWorkspaceWarning(machines: Pick<MachineList, 'get' | 'work'>, workspaceId: string): Promise<{ message: string; detail: string }> {
  return stopWarning(machines.get(workspaceId)?.name ?? workspaceId, await inTime(machines.work(workspaceId)) ?? [])
}

/** "Claude, npm and 2 more". */
export function workSummary(work: readonly RunningWork[], max = 3): string {
  const labels = work.map((w) => w.label)
  if (labels.length <= max) return labels.length > 1 ? `${labels.slice(0, -1).join(', ')} and ${labels[labels.length - 1]}` : labels[0] ?? ''
  return `${labels.slice(0, max).join(', ')} and ${labels.length - max} more`
}

/** The warning before leaving `stopping`, in words every shell can show:
 *  `verb` is what the person does (close the workspaces, quit the app,
 *  forget the computer). */
export function stoppingWarning(stopping: readonly StoppingWorkspace[], verb: 'close' | 'quit' | 'forget'): { message: string; detail: string } {
  const one = stopping.length === 1 ? stopping[0] : null
  const action = { close: 'Closing', quit: 'Quitting', forget: 'Forgetting' }[verb]
  const lines = one ? [`Still running: ${workSummary(one.work)}.`] : ['Still running:', ...stopping.map((w) => `${w.name}: ${workSummary(w.work)}`)]
  return {
    message: one ? `${action} stops ${one.name}` : `${action} stops ${stopping.length} workspaces`,
    detail: [...lines, '', 'To keep it running, turn on “Keep awake” first.'].join('\n'),
  }
}
