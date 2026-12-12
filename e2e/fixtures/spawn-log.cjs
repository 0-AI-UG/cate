/* global require, process */
/* eslint-disable @typescript-eslint/no-require-imports -- loaded through NODE_OPTIONS=--require */
// Profiling aid (e2e/perf-audit-2026-12-10.spec.ts): appends one JSON line per
// child process spawned by this Node/Electron process to $CATE_SPAWN_LOG.
// Catches spawn, execFile, exec and fork (all go through ChildProcess#spawn).
const fs = require('node:fs')
const { ChildProcess } = require('node:child_process')
const file = process.env.CATE_SPAWN_LOG
if (file) {
  const who = process.versions.electron ? 'main' : /runtime/.test(process.argv.slice(1).join(' ')) ? 'daemon' : 'other'
  const original = ChildProcess.prototype.spawn
  ChildProcess.prototype.spawn = function (options) {
    try {
      fs.appendFileSync(file, JSON.stringify({ t: Date.now(), who, pid: process.pid, file: options && options.file, args: options && options.args ? options.args.slice(1, 4) : [] }) + '\n')
    } catch { /* profiling only */ }
    return original.apply(this, arguments)
  }
}
