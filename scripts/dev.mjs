// `npm run dev`: runs `electron-vite dev` with a Cate home of its own
// (~/.cate-dev, or CATE_HOME), so it never shares a daemon with the installed
// app, and stops that home's daemon when it exits: one with network access on
// never stops on its own. It also opens a local CDP port (default 9222, see
// below).

import { execFileSync, spawn } from 'node:child_process'
import { readFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'

const cateHome = path.resolve(process.env.CATE_HOME || path.join(os.homedir(), '.cate-dev'))

// Chromium DevTools Protocol on localhost, for local CDP clients
// (chrome://inspect, Playwright connectOverCDP). CATE_CDP_PORT overrides the
// port, 0 turns it off; an explicit --remoteDebuggingPort argument wins.
// Arguments after `--` go to Electron, so the flag goes before them.
const args = process.argv.slice(2)
const sep = args.indexOf('--') === -1 ? args.length : args.indexOf('--')
const cdpPort = process.env.CATE_CDP_PORT || '9222'
if (!/^\d+$/.test(cdpPort) || Number(cdpPort) > 65535) {
  console.error(`[dev] CATE_CDP_PORT must be a port number or 0, got "${cdpPort}"`)
  process.exit(1)
}
const explicit = args.slice(0, sep).some((a) => /^--remote(DebuggingPort|-debugging-port)(=|$)/.test(a))
if (cdpPort !== '0' && !explicit) args.splice(sep, 0, '--remoteDebuggingPort', cdpPort)

const child = spawn('electron-vite', ['dev', ...args], {
  stdio: 'inherit',
  env: { ...process.env, CATE_HOME: cateHome },
  shell: process.platform === 'win32',
})

// Ctrl-C reaches electron-vite through the process group: wait for it to exit.
process.on('SIGINT', () => {})
for (const signal of ['SIGTERM', 'SIGHUP']) {
  process.on(signal, () => { child.kill(signal) })
}

child.on('exit', (code, signal) => {
  stopDaemon()
  process.exit(code ?? (signal ? 1 : 0))
})

function stopDaemon() {
  let pid
  try { ({ pid } = JSON.parse(readFileSync(path.join(cateHome, 'machine', 'runtime.json'), 'utf-8'))) } catch { return }
  if (!isRuntime(pid)) return
  // The daemon shuts down cleanly on SIGTERM (hangs up its shells first).
  try {
    process.kill(pid, 'SIGTERM')
    console.log(`[dev] stopped the daemon of ${cateHome} (pid ${pid})`)
  } catch {}
}

/** runtime.json outlives the daemon, so its pid may be another process now. */
function isRuntime(pid) {
  try {
    return execFileSync('ps', ['-p', String(pid), '-o', 'command='], { encoding: 'utf-8' }).includes('runtime.cjs')
  } catch {
    return false
  }
}
