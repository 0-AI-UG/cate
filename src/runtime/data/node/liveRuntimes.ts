// The runtimes running on this machine (architecture 7.3): a workspace data
// directory whose runtime.json names a live pid and whose socket answers. A
// runtime.json left by a killed runtime (whose pid may be reused) does not
// count. The daemon's nesting check and a desktop client's list of
// workspaces running in the background read the same thing.

import { promises as fs } from 'node:fs'
import net from 'node:net'
import path from 'node:path'
import { DATA_FILES, type RuntimeInfo } from '../contract'
import { workspacesDir } from './paths'

export async function readRuntimeInfo(dataDir: string): Promise<RuntimeInfo | undefined> {
  try {
    return JSON.parse(await fs.readFile(path.join(dataDir, DATA_FILES.runtimeInfo), 'utf8')) as RuntimeInfo
  } catch {
    return undefined
  }
}

/** Whether something accepts a connection on the local endpoint. */
export function socketAnswers(endpoint: string, timeoutMs: number): Promise<boolean> {
  return new Promise((resolve) => {
    const socket = net.connect(endpoint)
    const done = (alive: boolean) => {
      clearTimeout(timer)
      socket.destroy()
      resolve(alive)
    }
    const timer = setTimeout(() => done(false), timeoutMs)
    socket.once('connect', () => done(true))
    socket.once('error', () => done(false))
  })
}

/** Whether a process `pid` lives on this machine (one owned by another user
 *  counts). Anything but a positive integer is not a live pid. */
export function pidAlive(pid: unknown): boolean {
  if (!Number.isInteger(pid) || (pid as number) <= 0) return false
  try {
    process.kill(pid as number, 0)
    return true
  } catch (err) {
    return (err as NodeJS.ErrnoException).code === 'EPERM'
  }
}

export interface LiveRuntime {
  runtimeId: string
  /** Canonical workspace root. */
  root: string
  /** Its local socket. */
  endpoint: string
}

/** Every live runtime of this machine's user, those `skip` passes over
 *  excepted (their socket is not probed). */
export async function liveRuntimes(options: { home?: string; skip?: (info: RuntimeInfo) => boolean } = {}): Promise<LiveRuntime[]> {
  const dir = workspacesDir(options.home)
  const ids = await fs.readdir(dir).catch(() => [] as string[])
  const found = await Promise.all(ids.map(async (id): Promise<LiveRuntime | null> => {
    const info = await readRuntimeInfo(path.join(dir, id))
    if (!info || typeof info.root !== 'string' || typeof info.endpoints?.local !== 'string' || !pidAlive(info.pid)) return null
    if (options.skip?.(info)) return null
    if (!(await socketAnswers(info.endpoints.local, 1000))) return null
    return { runtimeId: info.runtimeId ?? id, root: info.root, endpoint: info.endpoints.local }
  }))
  return found.filter((r): r is LiveRuntime => r !== null)
}
