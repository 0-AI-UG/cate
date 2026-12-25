// Whether this machine's daemon runs: `machine/runtime.json` names its pid
// and socket. One left by a killed daemon names a dead pid, or one reused.

import { promises as fs } from 'node:fs'
import net from 'node:net'
import path from 'node:path'
import { MACHINE_FILES, type RuntimeInfo } from '../contract'
import { machineDir } from './paths'

export async function readRuntimeInfo(cateHomeDir?: string): Promise<RuntimeInfo | undefined> {
  try {
    return JSON.parse(await fs.readFile(path.join(machineDir(cateHomeDir), MACHINE_FILES.runtimeInfo), 'utf8')) as RuntimeInfo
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
