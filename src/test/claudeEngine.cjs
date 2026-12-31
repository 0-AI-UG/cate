/* global require, exports, process, fetch, setTimeout, AbortController, AbortSignal */
/* eslint-disable @typescript-eslint/no-require-imports */
// As much of Claude Code's plugin engine as Cate's module (claudeModule.ts)
// uses, so that tests run the module itself without Claude Code: it loads the
// plugin folders CLAUDE_CODE_PLUGIN_DIRS names and fires events at their hooks.
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { spawnSync } = require('node:child_process')

/** `abort`: ends the running turn. `live`: what the session is now, which a
 *  test may change: its transcript, folder and agents. */
exports.createClaudeEngine = async ({ env, transcriptPath, cwd, abort = () => {}, live = {} }) => {
  const hooks = []
  Object.assign(live, { transcriptPath, cwd, agents: [], ...live })
  const $ = {
    env: { get: async (name) => env[name] },
    clock: { sleep: (ms) => new Promise((resolve) => setTimeout(resolve, ms)) },
    session: {
      info: async () => ({ platform: process.platform === 'win32' ? 'windows' : process.platform, transcriptPath: live.transcriptPath }),
      id: async () => path.basename(live.transcriptPath, '.jsonl'),
      cwd: async () => live.cwd,
    },
    agent: { list: async () => live.agents },
    process: { run: async ([command, ...args]) => spawnSync(command, args, { encoding: 'utf8' }) },
    http: { fetch: async (url, { timeoutMs, ...init }) => {
      const response = await fetch(url, { ...init, signal: AbortSignal.timeout(timeoutMs) }).catch((error) => { throw new Error(String(error.cause?.code ?? error)) })
      return { status: response.status, text: await response.text() }
    } },
    turn: { abort: async (which) => { abort(which) } },
  }
  for (const folder of (env.CLAUDE_CODE_PLUGIN_DIRS ?? '').split(path.delimiter).filter(Boolean)) {
    const { modules } = JSON.parse(fs.readFileSync(path.join(folder, 'hooks', 'hooks.json'), 'utf8'))
    for (const module of modules) {
      const copy = path.join(fs.mkdtempSync(path.join(os.tmpdir(), 'cate-claude-engine-')), 'register.mjs')
      fs.copyFileSync(path.join(folder, 'hooks', module), copy)
      const { register } = await import(`file://${copy}`)
      fs.rmSync(path.dirname(copy), { recursive: true })
      register((event, hook) => { hooks.push({ event, hook }) })
    }
  }
  /** Runs the event's hooks around what the engine does itself. */
  const fire = (event, e = {}, own = async () => undefined, signal = new AbortController().signal) => {
    const chain = hooks.filter((one) => one.event === event).map(({ hook }) => hook)
    const run = (index) => {
      if (index === chain.length) return own
      return Object.assign((given = e) => chain[index]($, Object.freeze({ ...given }), Object.assign(run(index + 1), { signal })), { signal })
    }
    return Promise.resolve(run(0)(e))
  }
  return { fire, hooks: hooks.length }
}
