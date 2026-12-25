// The daemon a dev run started, which it stops when it ends: one with network
// access on never stops on its own.

import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import path from 'node:path'

/** Call before the run starts anything. The returned function stops the
 *  home's daemon and returns its pid, or null: a daemon of another build, or
 *  one that ran already (this run may be in a terminal of it), is not this
 *  run's to stop. */
export function devDaemon(cateHome, build, { isRuntime = isRuntimeProcess, kill = process.kill } = {}) {
  const running = () => {
    try {
      const daemon = JSON.parse(readFileSync(path.join(cateHome, 'machine', 'runtime.json'), 'utf-8'))
      return isRuntime(daemon.pid) ? daemon : null
    } catch {
      return null
    }
  }
  const before = running()?.pid
  return () => {
    const daemon = running()
    if (!daemon || daemon.pid === before || daemon.build !== build) return null
    // It shuts down cleanly on SIGTERM (hangs up its shells first).
    try { kill(daemon.pid, 'SIGTERM') } catch { return null }
    return daemon.pid
  }
}

/** runtime.json outlives the daemon, so its pid may be another process now. */
function isRuntimeProcess(pid) {
  try {
    return execFileSync('ps', ['-p', String(pid), '-o', 'command='], { encoding: 'utf-8' }).includes('runtime.cjs')
  } catch {
    return false
  }
}
