// Where Cate's data and the daemon's local endpoint live on this machine.
// Pure Node path helpers, shared by the daemon, the desktop shell (which may
// not import the runtime side) and the CLI.

import { randomBytes } from 'node:crypto'
import { promises as fs, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { idFromPath, MACHINE_FILES, windowsPipeName } from '../contract'

/** This user's Cate folder: `CATE_HOME`, or `~/.cate`. */
export function cateHome(env: NodeJS.ProcessEnv = process.env): string {
  return env.CATE_HOME ? path.resolve(env.CATE_HOME) : path.join(os.homedir(), '.cate')
}

/** What belongs to the machine: its socket, key, settings and devices. */
export function machineDir(cateHomeDir: string = cateHome()): string {
  return path.join(cateHomeDir, 'machine')
}

/** What belongs to the workspaces: a data directory each. */
export function workspacesDir(cateHomeDir: string = cateHome()): string {
  return path.join(cateHomeDir, 'workspaces')
}

export function workspaceDataDir(workspaceId: string, cateHomeDir: string = cateHome()): string {
  return path.join(workspacesDir(cateHomeDir), workspaceId)
}

export async function canonicalRoot(root: string): Promise<string> {
  return fs.realpath(path.resolve(root))
}

/** Whether `p` lies in `dir`, below it. */
export function isInside(dir: string, p: string): boolean {
  const rel = path.relative(dir, p)
  return rel !== '' && rel !== '..' && !rel.startsWith(`..${path.sep}`) && !path.isAbsolute(rel)
}

/** Longest socket path `bind`/`connect` accept, in bytes without the NUL
 *  (`sun_path` is 104 bytes on macOS and the BSDs, 108 on Linux). */
function socketPathMax(platform: NodeJS.Platform): number {
  return platform === 'linux' || platform === 'android' ? 107 : 103
}

/** Where a too-long endpoint is reached instead: `/tmp/cate-<uid>/<id>` is a
 *  symlink to the machine dir, so the socket file itself stays there and
 *  still is the lock. `/tmp` rather than `os.tmpdir()`: every process
 *  (daemon, desktop, CLI) must compute the same path whatever its env. */
export function shortSocketDir(uid: number = process.getuid?.() ?? 0): string {
  return `/tmp/cate-${uid}`
}

/** The random part of this home's pipe name, kept in `<cateHome>/pipe-key`
 *  (made on first use). */
function pipeKey(cateHomeDir: string): string {
  const file = path.join(cateHomeDir, 'pipe-key')
  const read = () => readFileSync(file, 'utf-8').trim()
  try {
    return read()
  } catch { /* first use */ }
  mkdirSync(cateHomeDir, { recursive: true, mode: 0o700 })
  try {
    writeFileSync(file, randomBytes(8).toString('hex'), { flag: 'wx', mode: 0o600 })
  } catch { /* another process made it first */ }
  return read()
}

/** The daemon's local endpoint: a socket in the machine dir, or a named pipe
 *  on Windows. When that path is too long for a socket (a long HOME), the
 *  socket is reached through a short symlinked dir; `ensureLocalEndpoint`
 *  makes it. */
export function localEndpoint(cateHomeDir: string = cateHome(), platform: NodeJS.Platform = process.platform): string {
  if (platform === 'win32') return windowsPipeName(pipeKey(cateHomeDir))
  const direct = path.join(machineDir(cateHomeDir), MACHINE_FILES.socket)
  if (Buffer.byteLength(direct) <= socketPathMax(platform)) return direct
  return path.join(shortLink(cateHomeDir), MACHINE_FILES.socket)
}

function shortLink(cateHomeDir: string): string {
  return path.join(shortSocketDir(), idFromPath(machineDir(cateHomeDir)))
}

/** `localEndpoint`, with the short symlink in place when it is needed. The
 *  daemon calls it before binding and every dialer before connecting; it is
 *  idempotent and repairs a link a tmp cleaner removed. Refuses a short dir
 *  another user could write to. */
export async function ensureLocalEndpoint(cateHomeDir: string = cateHome(), platform: NodeJS.Platform = process.platform): Promise<string> {
  const endpoint = localEndpoint(cateHomeDir, platform)
  const target = machineDir(cateHomeDir)
  if (platform === 'win32' || endpoint === path.join(target, MACHINE_FILES.socket)) return endpoint
  const dir = shortSocketDir()
  await fs.mkdir(dir, { mode: 0o700 }).catch((error: NodeJS.ErrnoException) => {
    if (error.code !== 'EEXIST') throw error
  })
  const stat = await fs.lstat(dir)
  const uid = process.getuid?.()
  if (!stat.isDirectory() || (uid !== undefined && stat.uid !== uid) || (stat.mode & 0o077) !== 0) {
    throw new Error(`${dir} is not a private directory owned by this user`)
  }
  const link = shortLink(cateHomeDir)
  if (await linkTarget(link) === target) return endpoint
  await fs.rm(link, { force: true })
  try {
    await fs.symlink(target, link)
  } catch (error) {
    // A concurrent dialer made the same link.
    if ((error as NodeJS.ErrnoException).code !== 'EEXIST' || await linkTarget(link) !== target) throw error
  }
  return endpoint
}

async function linkTarget(link: string): Promise<string | undefined> {
  try {
    return await fs.readlink(link)
  } catch {
    return undefined
  }
}
