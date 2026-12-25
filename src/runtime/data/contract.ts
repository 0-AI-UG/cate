// Where Cate keeps things on a machine: ids and file names. Pure.

import { sha256 } from '@noble/hashes/sha2.js'
import { base32Encode, utf8Encode } from '../security/contract'

const ID_LENGTH = 16

/** A path as an id: the first 16 characters of the lowercase base32 SHA-256
 *  of it. */
export function idFromPath(canonicalPath: string): string {
  return base32Encode(sha256(utf8Encode(canonicalPath))).slice(0, ID_LENGTH)
}

/** A workspace's id on its machine, from its canonical (realpath'd) root. */
export function workspaceIdFromRoot(canonicalRoot: string): string {
  return idFromPath(canonicalRoot)
}

export function isWorkspaceId(value: unknown): value is string {
  return typeof value === 'string' && /^[a-z2-7]{16}$/.test(value)
}

/** The local transport on Windows; elsewhere it is `machine/runtime.sock`.
 *  `homeKey` is a random part only this user can read (Node cannot set a
 *  pipe's ACL), so another user can neither guess the name nor take it. */
export function windowsPipeName(homeKey: string): string {
  return `\\\\.\\pipe\\cate-${homeKey}`
}

export interface RuntimeEndpoints {
  local: string
  /** LAN WebSocket, when network access is on. */
  sameNetwork?: { port: number; addresses: string[] }
  /** The Cate Connect service the runtime registers with. */
  cateConnect?: { url: string }
}

/** `machine/runtime.json`, written after the daemon binds its socket. */
export interface RuntimeInfo {
  /** The machine's id on the network, from its key. */
  machineId: string
  pid: number
  version: string
  /** The daemon's build (`scripts/build-id.mjs`), when bundled: its install
   *  `runtime/<build>/` is kept while it runs. */
  build?: string
  endpoints: RuntimeEndpoints
}

/** A stopping daemon gives up on a stuck shutdown and exits after this long,
 *  so a new daemon can wait that long for the previous one to be gone. */
export const RUNTIME_STOP_DEADLINE_MS = 5_000

// File names inside <cate home>/machine/.
export const MACHINE_FILES = {
  socket: 'runtime.sock',
  runtimeInfo: 'runtime.json',
  secrets: 'secrets.json',
  settings: 'settings.json',
  devices: 'devices.json',
  push: 'push.json',
  workspaces: 'workspaces.json',
  agents: 'agents',
  logs: 'logs',
} as const

// File and folder names inside <cate home>/workspaces/<workspaceId>/.
export const WORKSPACE_FILES = {
  document: 'document.json',
  sessions: 'sessions',
  buffers: 'buffers',
  secrets: 'secrets.json',
  trust: 'trust.json',
  grants: 'grants.json',
  skills: 'skills',
  skillSources: 'skills/sources.json',
  browser: 'browser',
  downloads: 'browser/downloads',
  agents: 'agents',
  terminalLogs: 'terminal-logs',
  terminalCli: 'terminal-cli',
  screenshots: 'screenshots',
} as const
