// A client on the machine finds its daemon by the socket, and starts it when
// nothing answers. Desktop only: the client core receives the connected byte
// pipe from the shell.

import fs from 'node:fs'
import path from 'node:path'
import type { ByteDuplex } from '@kernel/rpc/contract'
import { MACHINE_FILES } from '@runtime/data/contract'
import { cateHome, ensureLocalEndpoint, machineDir } from '@runtime/data/node'
import { dialLocal, dialLocalRetrying } from '@runtime/transports/node'
import { installLayout, START_LOCAL_BUDGET_MS } from '../contract'
import { spawnDetachedDaemon } from '../node'

export interface StartLocalOptions {
  /** The install to start (`<cate home>/runtime/<build>/`). */
  installDir?: string
  /** Run this Node and bundle instead of an install (dev builds). */
  launch?: { node: string; bundle: string }
  /** The daemon's environment, `CATE_HOME` included. Default: this process's. */
  env?: NodeJS.ProcessEnv
  budgetMs?: number
}

export interface LocalRuntime {
  endpoint: string
  duplex: ByteDuplex
  /** This call started the daemon. */
  started: boolean
}

/** Dials the machine's socket once, without starting the daemon. */
export async function attachLocalRuntime(env: NodeJS.ProcessEnv = process.env): Promise<ByteDuplex> {
  return dialLocal(await ensureLocalEndpoint(cateHome(env)))
}

/** Connects to the machine's daemon, starting it first if nothing answers. */
export async function startLocalRuntime(options: StartLocalOptions): Promise<LocalRuntime> {
  const env = options.env ?? process.env
  const home = cateHome(env)
  const endpoint = await ensureLocalEndpoint(home)
  try {
    return { endpoint, duplex: await dialLocal(endpoint), started: false }
  } catch { /* not running */ }

  const program = options.launch ?? (options.installDir ? installLayout(options.installDir, process.platform) : null)
  if (!program) throw new Error('no Cate runtime to start')
  if (!fs.existsSync(program.node)) throw new Error(`the Cate runtime is not installed (${program.node} is missing)`)
  // The serving process itself, detached: `serve --detach` would spawn a
  // second copy and cost another Node start and bundle load.
  spawnDetachedDaemon({
    node: program.node,
    bundle: program.bundle,
    logFile: path.join(machineDir(home), MACHINE_FILES.logs, 'daemon.out.log'),
    env,
  })
  const duplex = await dialLocalRetrying(endpoint, { budgetMs: options.budgetMs ?? START_LOCAL_BUDGET_MS })
  return { endpoint, duplex, started: true }
}
