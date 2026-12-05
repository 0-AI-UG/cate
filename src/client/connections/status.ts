// What a connection's state means to the person, in words, and what they can
// do about it: one table every shell shows (how it shows it is its own). Each
// state that is not `connected` names its trouble and offers only actions that
// work for this connection: a runtime the transport cannot start is not
// offered a start.

import type { ConnectionState } from './connection'
import { runtimeMismatch, type RuntimeMismatch } from './runtimeUpdate'

/** "5 minutes ago", coarse. */
export function relativeTime(then: number, now: number = Date.now()): string {
  const seconds = Math.max(0, Math.round((now - then) / 1000))
  if (seconds < 60) return 'just now'
  const minutes = Math.round(seconds / 60)
  if (minutes < 60) return `${minutes} minute${minutes === 1 ? '' : 's'} ago`
  const hours = Math.round(minutes / 60)
  if (hours < 24) return `${hours} hour${hours === 1 ? '' : 's'} ago`
  const days = Math.round(hours / 24)
  return `${days} day${days === 1 ? '' : 's'} ago`
}

/** What the person can do: update a runtime of an older version to this
 *  client's, update this app to a newer runtime's version, try again, start
 *  a stopped runtime, close the workspace (drop it from the list), pair
 *  again, stop the running workspace a folder overlaps, or open that one
 *  instead (when the folder lies inside it). */
export type ConnectionRemedy = 'updateRuntime' | 'updateApp' | 'retry' | 'start' | 'close' | 'pair' | 'stopOverlapping' | 'openOverlapping'

/** The last part of a path: what people call a folder. */
export function folderName(root: string): string {
  return root.split(/[\\/]/).filter(Boolean).pop() ?? root
}

export interface ConnectionStatus {
  /** A short heading. */
  title: string
  /** One or two sentences. */
  message: string
  /** Original diagnostic, shown only on request. */
  details?: string
  /** In the order to offer them; the first is the main one. */
  remedies: ConnectionRemedy[]
}

export interface StatusContext {
  /** Dialing starts the runtime when nothing answers (`startsRuntime`). */
  startsRuntime: boolean
  /** This client's version. */
  version: string
  /** The shared update controller's decision, not a release comparison. */
  requiredUpdate?: RuntimeMismatch | null
  now?: number
}

/** The folder of a dial error that says the workspace folder is gone. */
export function missingFolderOf(error: string | undefined): string | null {
  return /ENOENT[^,]*, realpath '([^']+)'/.exec(error ?? '')?.[1] ?? null
}

/** A dial error worth showing: one written for people (ssh, the bridge), not
 *  a socket path, errno or timing. */
function readableError(error: string | undefined): string | null {
  if (!error) return null
  if (/\bE[A-Z]{3,}\b|wss?:\/\/|\d+ ?ms\b|\.sock\b|\\\\\.\\pipe|did not answer at/.test(error)) return null
  return error.replace(/\.$/, '')
}

/** The state in words and what to do about it; null when connected. */
export function connectionStatus(state: ConnectionState, context: StatusContext): ConnectionStatus | null {
  const { startsRuntime, version, now } = context
  const unreachable: ConnectionRemedy[] = ['retry', 'close']
  switch (state.kind) {
    case 'connecting':
      return { title: 'Connecting', message: startsRuntime ? 'Starting the workspace runtime.' : 'Connecting to the workspace.', remedies: [] }
    case 'offline': {
      const missing = missingFolderOf(state.error)
      if (missing) {
        return { title: 'Folder not found', message: `${missing} was moved or deleted.`, remedies: ['close', 'retry'] }
      }
      if (/runtime tarball[\s\S]*is build[\s\S]*not /i.test(state.error ?? '')) {
        return { title: 'Runtime builds don’t match', message: 'Cate couldn’t install the runtime needed to open this workspace. Restart Cate with a matching runtime, then try again.', details: state.error, remedies: unreachable }
      }
      if ((state.error?.length ?? 0) > 240) {
        return { title: 'Couldn’t open workspace', message: 'Cate couldn’t connect to the workspace. Try again, or check the technical details for the cause.', details: state.error, remedies: unreachable }
      }
      const reason = readableError(state.error)
      if (state.lastSeen) {
        return { title: 'Offline', message: `Last connected ${relativeTime(state.lastSeen, now)}.${reason ? ` ${reason}.` : ''}`, remedies: unreachable }
      }
      return startsRuntime
        ? { title: 'Could not start', message: `The runtime did not start${reason ? `: ${reason}` : ''}.`, remedies: unreachable }
        // A network dial explains itself (why each way failed, what to change).
        : { title: 'Not reachable', message: reason ? `${reason}.` : 'Its machine may be off or offline.', remedies: unreachable }
    }
    case 'connected':
      return context.requiredUpdate
        ? { title: 'Runtime update needed', message: `The workspace runs Cate ${state.runtimeVersion}. Update it to ${version} for this app's runtime fixes and features; that ends its terminals and running agents for everyone.`, remedies: ['updateRuntime'] }
        : null
    case 'incompatible':
      return runtimeMismatch(state, version)?.update === 'app'
        ? { title: 'Update Cate', message: `The workspace runs Cate ${state.runtimeVersion}, newer than this app (${version}). Update Cate to use it.`, remedies: ['updateApp'] }
        : { title: 'Runtime update needed', message: `The workspace runs Cate ${state.runtimeVersion}. Update it to ${version} to use it; that ends its terminals and running agents.`, remedies: ['updateRuntime'] }
    case 'refused':
      if (state.overlaps) {
        const other = folderName(state.overlaps.root)
        return state.overlaps.inside
          ? { title: `${other} is still running`, message: `This folder is inside ${other}, which is still running. Workspaces can't overlap: stop ${other} to open this folder, or open ${other} instead. This opens by itself once ${other} stops.`, details: state.message, remedies: ['stopOverlapping', 'openOverlapping', 'close'] }
          : { title: `${other} is still running`, message: `This folder contains ${other}, which is still running. Workspaces can't overlap: stop ${other} to open this folder. This opens by itself once ${other} stops.`, details: state.message, remedies: ['stopOverlapping', 'close'] }
      }
      if (state.unpaired) {
        return { title: 'Not paired', message: 'Pair again with a new code.', remedies: ['pair', 'close'] }
      }
      return { title: 'Connection refused', message: state.message, remedies: ['retry'] }
    case 'stopped':
      return startsRuntime
        ? { title: 'Runtime stopped', message: 'Its terminals and agents have ended.', remedies: ['start'] }
        : { title: 'Runtime stopped', message: 'It runs again when opened on its machine.', remedies: ['retry', 'close'] }
    default:
      return null
  }
}
