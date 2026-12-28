// Entry of the `cate` CLI.

import { cateApiTimeoutMs } from '@kernel/api/contract'
import { fileApi } from '@workspace/files/contract/api'
import { CLIENT_TIMEOUT_SLACK_MS, EXIT_ENV, runCli, type CliDeps, type HelpStyle } from './engine'
import { serveCommand, SERVE_SUMMARY } from './serve'
import { connectSocket } from './socketPort'
import { CATE_API } from '@panels/api'
import { RUNTIME_VERSION } from '@runtime/daemon/contract'

const storeOutput: CliDeps['storeOutput'] = async (port, name, data) => {
  const { store } = fileApi.methods
  const stored = await port.call(store.method, { name, data }, cateApiTimeoutMs(store, {}) + CLIENT_TIMEOUT_SLACK_MS)
  return (stored as { path: string }).path
}

const stdout = (text: string) => { process.stdout.write(`${text}\n`) }
const stderr = (text: string) => { process.stderr.write(`${text}\n`) }

/** Commands that are not API methods. */
const EXTRA_COMMANDS: CliDeps['extraCommands'] = {
  serve: {
    summary: SERVE_SUMMARY,
    run: serveCommand({ cwd: process.cwd(), env: process.env, execPath: process.execPath, platform: process.platform, stdout, stderr }),
  },
}

/** Help fits the terminal (60 to 100 columns) and is bold only on a TTY without NO_COLOR. */
function helpStyle(): HelpStyle {
  const columns = process.stdout.columns ?? 80
  return {
    width: Math.min(Math.max(columns, 60), 100),
    color: process.stdout.isTTY === true && !process.env.NO_COLOR,
  }
}

/** Runs the CLI. */
export function main(argv: string[], extraCommands: CliDeps['extraCommands'] = EXTRA_COMMANDS): Promise<number> {
  return runCli(argv, CATE_API, {
    env: process.env,
    cwd: process.cwd(),
    stdout,
    stderr,
    connect: (socketPath, token) => connectSocket(socketPath, token, RUNTIME_VERSION),
    storeOutput,
    extraCommands,
    style: helpStyle(),
  })
}

if (typeof require !== 'undefined' && require.main === module) {
  main(process.argv.slice(2)).then(
    (code) => { process.exitCode = code },
    (err) => {
      process.stderr.write(`cate: ${err instanceof Error ? err.message : String(err)}\n`)
      process.exitCode = EXIT_ENV
    },
  )
}
