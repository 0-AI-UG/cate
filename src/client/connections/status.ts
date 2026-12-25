// What a connection's state means to the person, in words, and what they can
// do about it: one table every shell shows (how it shows it is its own). Each
// state that is not `connected` names its trouble and offers only actions that
// work for this connection: a runtime the transport cannot start is not
// offered a start.

import type { ConnectionState } from './state'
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

/** What to say about a folder that overlaps an open workspace. */
export function overlapWords({ root, inside }: { root: string; inside: boolean }): { title: string; message: string } {
  const other = folderName(root)
  return { title: `${other} is still running`, message: `This folder ${inside ? 'is inside' : 'contains'} ${other}. It opens when ${other} stops.` }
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
  /** Trying again starts it when nothing runs (`startsRuntime`). */
  startsRuntime: boolean
  /** This client's version. */
  version: string
  /** The shared update controller's decision, not a release comparison. */
  requiredUpdate?: RuntimeMismatch | null
  now?: number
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
      return { title: 'Connecting', message: startsRuntime ? 'Starting Cate.' : 'Connecting to the computer.', remedies: [] }
    case 'offline': {
      if (/runtime tarball[\s\S]*is build[\s\S]*not /i.test(state.error ?? '')) {
        return { title: 'Couldn’t install Cate', message: 'What there is to install does not match this app. Restart Cate, then try again.', details: state.error, remedies: unreachable }
      }
      if ((state.error?.length ?? 0) > 240) {
        return { title: 'Couldn’t connect', message: 'See technical details for the cause.', details: state.error, remedies: unreachable }
      }
      const reason = readableError(state.error)
      if (state.lastSeen) {
        return { title: 'Offline', message: `Last connected ${relativeTime(state.lastSeen, now)}.${reason ? ` ${reason}.` : ''}`, remedies: unreachable }
      }
      return startsRuntime
        ? { title: 'Could not start', message: `Cate did not start${reason ? `: ${reason}` : ''}.`, remedies: unreachable }
        // A network dial explains itself (why each way failed, what to change).
        : { title: 'Not reachable', message: reason ? `${reason}.` : 'The computer may be off or offline.', remedies: unreachable }
    }
    case 'connected':
      return context.requiredUpdate
        ? { title: 'Update ready', message: `The computer runs Cate ${state.runtimeVersion}. Update it to ${version} for this app's fixes and features; that ends the terminals and running agents of every workspace on it, for everyone.`, remedies: ['updateRuntime'] }
        : null
    case 'incompatible':
      return runtimeMismatch(state, version)?.update === 'app'
        ? { title: 'Update Cate', message: `The computer runs Cate ${state.runtimeVersion}, newer than this app (${version}). Update Cate to use it.`, remedies: ['updateApp'] }
        : { title: 'Update ready', message: `The computer runs Cate ${state.runtimeVersion}. Update it to ${version} to use it; that ends the terminals and running agents of every workspace on it.`, remedies: ['updateRuntime'] }
    case 'refused': {
      if (state.overlaps) {
        return {
          ...overlapWords(state.overlaps),
          details: state.message,
          remedies: state.overlaps.inside ? ['stopOverlapping', 'openOverlapping', 'close'] : ['stopOverlapping', 'close'],
        }
      }
      const missing = /^The folder (.+) does not exist\.$/.exec(state.message)?.[1]
      if (missing) {
        return { title: 'Folder not found', message: `${missing} was moved or deleted.`, remedies: ['close', 'retry'] }
      }
      if (state.unpaired) {
        return { title: 'Not paired', message: 'Pair again with a new code.', remedies: ['pair', 'close'] }
      }
      return { title: 'Connection refused', message: state.message, remedies: ['retry'] }
    }
    case 'stopped':
      return startsRuntime
        ? { title: 'Workspace stopped', message: 'Its terminals and agents have ended.', remedies: ['start'] }
        : { title: 'Workspace stopped', message: 'It runs again when opened on its computer.', remedies: ['retry', 'close'] }
    default:
      return null
  }
}
