// `npm run dev` and every `dev:*` script: runs `electron-vite dev` with a Cate
// home of its own (~/.cate-dev, or CATE_HOME), so it never shares a daemon with
// the installed app, and stops the daemon it started when it exits
// (dev-daemon.mjs). It also opens a local CDP port (default 9222, see below).

import { spawn } from 'node:child_process'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { computeBuildId } from './build-id.mjs'
import { devDaemon } from './dev-daemon.mjs'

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

const stopDaemon = devDaemon(cateHome, computeBuildId(fileURLToPath(new URL('..', import.meta.url))))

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
  const pid = stopDaemon()
  if (pid) console.log(`[dev] stopped the daemon of ${cateHome} (pid ${pid})`)
  process.exit(code ?? (signal ? 1 : 0))
})
