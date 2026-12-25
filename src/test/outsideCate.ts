// The tests often run in a Cate terminal. With its launcher left on PATH, a
// `cate` that a test expects to be gone acts on the developer's own workspace.

import { existsSync } from 'node:fs'
import path from 'node:path'

/** This process's environment without the Cate terminal it may run in. */
export function envOutsideCate(): NodeJS.ProcessEnv {
  const { CATE_SOCKET: _socket, CATE_TOKEN: _token, CATE_HOME: _home, ...env } = process.env
  const key = Object.keys(env).find((name) => name.toUpperCase() === 'PATH') ?? 'PATH'
  const dirs = (env[key] ?? '').split(path.delimiter).filter((dir) => !existsSync(path.join(dir, 'cate')))
  return { ...env, [key]: dirs.join(path.delimiter) }
}
