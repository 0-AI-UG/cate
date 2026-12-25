import { spawn } from 'node:child_process'
import { promises as fs } from 'node:fs'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { bytesToHex } from '../security/contract'
import { isWorkspaceId, workspaceIdFromRoot } from './contract'
import {
  acquireRuntimeSocket,
  ensureDataDir,
  ensureMachineDir,
  ensureMachineKeyPair,
  machinePaths,
  openSecretsFile,
  writeRuntimeInfo,
} from './runtime'
import { cateHome, ensureLocalEndpoint, readRuntimeInfo, localEndpoint, shortSocketDir, workspaceDataDir, workspaceIdFor } from './node'

let tmp: string
const servers: net.Server[] = []

beforeEach(async () => {
  // Short prefix: Unix socket paths are limited to ~104 bytes on macOS.
  tmp = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'cd-')))
  await ensureMachineDir(tmp)
})

afterEach(async () => {
  for (const server of servers.splice(0)) await new Promise((resolve) => server.close(resolve))
  await fs.rm(tmp, { recursive: true, force: true })
})

describe('workspaceId', () => {
  it('is 16 lowercase base32 characters and stable', () => {
    const id = workspaceIdFromRoot('/Users/me/project')
    expect(isWorkspaceId(id)).toBe(true)
    expect(workspaceIdFromRoot('/Users/me/project')).toBe(id)
    expect(workspaceIdFromRoot('/Users/me/project2')).not.toBe(id)
  })

  it('resolves symlinks and relative segments to the same id', async () => {
    const root = path.join(tmp, 'project')
    await fs.mkdir(root)
    await fs.symlink(root, path.join(tmp, 'link'))
    const id = await workspaceIdFor(root)
    expect(await workspaceIdFor(path.join(tmp, 'link'))).toBe(id)
    expect(await workspaceIdFor(path.join(root, '..', 'project'))).toBe(id)
    expect(id).toBe(workspaceIdFromRoot(root))
  })
})

describe('the Cate home', () => {
  it('is CATE_HOME, or .cate in the home directory', () => {
    expect(cateHome({})).toBe(path.join(os.homedir(), '.cate'))
    expect(cateHome({ CATE_HOME: tmp })).toBe(tmp)
  })

  it('has a private folder per workspace', async () => {
    const dir = workspaceDataDir('abcdefghijklmnop', tmp)
    expect(dir).toBe(path.join(tmp, 'workspaces', 'abcdefghijklmnop'))
    const paths = await ensureDataDir(dir)
    // Windows has no POSIX file modes.
    if (process.platform !== 'win32') expect((await fs.stat(dir)).mode & 0o777).toBe(0o700)
    expect(paths.session('panel-1')).toBe(path.join(dir, 'sessions', 'panel-1.json'))
    expect(() => paths.session('../x')).toThrow()
  })

  it('has one private folder and one endpoint for the machine', async () => {
    const paths = await ensureMachineDir(tmp)
    expect(paths.dir).toBe(path.join(tmp, 'machine'))
    if (process.platform !== 'win32') expect((await fs.stat(paths.dir)).mode & 0o777).toBe(0o700)
    expect(paths.socket).toBe(path.join(tmp, 'machine', 'runtime.sock'))
    expect(localEndpoint('/home/me/.cate', 'darwin')).toBe(path.join('/home/me/.cate', 'machine', 'runtime.sock'))
    const pipe = localEndpoint(tmp, 'win32')
    expect(pipe).toMatch(/^\\\\\.\\pipe\\cate-[0-9a-f]{16}$/)
    // Stable for the user, and private to them.
    expect(localEndpoint(tmp, 'win32')).toBe(pipe)
    if (process.platform !== 'win32') expect((await fs.stat(path.join(tmp, 'pipe-key'))).mode & 0o077).toBe(0)
  })

  it('writes and reads runtime.json', async () => {
    const info = { machineId: 'abcdefghijklmnop', pid: 1, version: '2.0.0', endpoints: { local: '/r.sock' } }
    await writeRuntimeInfo(tmp, info)
    expect(await readRuntimeInfo(tmp)).toEqual(info)
  })

  it('creates the machine key pair once, in a 0600 secrets.json, keeping other fields', async () => {
    await fs.writeFile(machinePaths(tmp).secrets, JSON.stringify({ browserPasswords: { a: 1 } }))
    const secrets = openSecretsFile(machinePaths(tmp).secrets)
    const first = await ensureMachineKeyPair(secrets)
    secrets.dispose()
    const reopened = openSecretsFile(machinePaths(tmp).secrets)
    const second = await ensureMachineKeyPair(reopened)
    reopened.dispose()
    expect(bytesToHex(second.publicKey)).toBe(bytesToHex(first.publicKey))
    if (process.platform !== 'win32') expect((await fs.stat(machinePaths(tmp).secrets)).mode & 0o777).toBe(0o600)
    const onDisk = JSON.parse(await fs.readFile(machinePaths(tmp).secrets, 'utf8'))
    expect(onDisk.browserPasswords).toEqual({ a: 1 })
    expect(onDisk.machineKey.publicKey).toBe(bytesToHex(first.publicKey))
  })
})

describe.skipIf(process.platform === 'win32')('socket lock', () => {
  it('lets one of two contenders bind; the other sees it running', async () => {
    const results = await Promise.all([acquireRuntimeSocket(tmp), acquireRuntimeSocket(tmp)])
    for (const result of results) if (result.kind === 'acquired') servers.push(result.server)
    expect(results.map((r) => r.kind).sort()).toEqual(['acquired', 'running'])
    expect((await fs.stat(machinePaths(tmp).socket)).mode & 0o777).toBe(0o600)
    const third = await acquireRuntimeSocket(tmp)
    expect(third.kind).toBe('running')
  })

  it('removes a stale socket left by a dead daemon', async () => {
    const socket = machinePaths(tmp).socket
    const child = spawn(process.execPath, ['-e', `require('net').createServer().listen(${JSON.stringify(socket)}, () => console.log('up'))`])
    await new Promise<void>((resolve) => child.stdout.once('data', () => resolve()))
    child.kill('SIGKILL')
    await new Promise((resolve) => child.once('exit', resolve))
    expect((await fs.lstat(socket)).isSocket()).toBe(true)

    const result = await acquireRuntimeSocket(tmp)
    expect(result.kind).toBe('acquired')
    if (result.kind === 'acquired') servers.push(result.server)
    await new Promise<void>((resolve, reject) => net.connect(socket).once('connect', function (this: net.Socket) { this.destroy(); resolve() }).once('error', reject))
  })

  it('of starts taking over the same stale socket, exactly one binds', async () => {
    const socket = machinePaths(tmp).socket
    const child = spawn(process.execPath, ['-e', `require('net').createServer().listen(${JSON.stringify(socket)}, () => console.log('up'))`])
    await new Promise<void>((resolve) => child.stdout.once('data', () => resolve()))
    child.kill('SIGKILL')
    await new Promise((resolve) => child.once('exit', resolve))

    const results = await Promise.all([1, 2, 3, 4].map(() => acquireRuntimeSocket(tmp)))
    for (const result of results) if (result.kind === 'acquired') servers.push(result.server)
    expect(results.filter((r) => r.kind === 'acquired')).toHaveLength(1)
    await expect(fs.stat(path.join(tmp, 'machine', 'takeover.lock'))).rejects.toThrow()
  })

  const owner =async (program: string, args: string[] = []) => {
    const child = spawn(program, args)
    await new Promise<void>((resolve) => child.once('spawn', () => resolve()))
    await writeRuntimeInfo(tmp, { machineId: 'abcdefghijklmnop', pid: child.pid!, version: '0', endpoints: { local: machinePaths(tmp).socket } })
    return child
  }

  it('kills a previous daemon stuck in its shutdown, then takes over', async () => {
    const program = path.join(tmp, 'runtime.cjs')
    await fs.writeFile(program, "process.on('SIGTERM', () => {}); setInterval(() => {}, 1000)")
    const stuck = await owner(process.execPath, [program])
    const exited = new Promise((resolve) => stuck.once('exit', (_code, signal) => resolve(signal)))

    const result = await acquireRuntimeSocket(tmp, { ownerExitMs: 200 })
    if (result.kind === 'acquired') servers.push(result.server)
    expect(result.kind).toBe('acquired')
    await expect(exited).resolves.toBe('SIGKILL')
  })

  it('leaves alone a live pid in runtime.json that is not a daemon (reused)', async () => {
    const other = await owner('sleep', ['30'])
    try {
      const result = await acquireRuntimeSocket(tmp, { ownerExitMs: 200 })
      if (result.kind === 'acquired') servers.push(result.server)
      expect(result.kind).toBe('acquired')
      expect(other.exitCode).toBeNull()
      expect(other.signalCode).toBeNull()
    } finally {
      other.kill('SIGKILL')
    }
  })

  it('does not delete a non-socket file at the endpoint', async () => {
    await fs.writeFile(machinePaths(tmp).socket, 'keep')
    await expect(acquireRuntimeSocket(tmp)).rejects.toThrow()
    expect(await fs.readFile(machinePaths(tmp).socket, 'utf8')).toBe('keep')
  })
})

describe.skipIf(process.platform === 'win32')('long home', () => {
  it('binds and dials through a short symlinked dir when the socket path is too long', async () => {
    const home = path.join(tmp, 'h'.repeat(60), 'u'.repeat(40))
    const paths = await ensureMachineDir(home)
    const expected = localEndpoint(home)
    const link = path.dirname(expected)
    try {
      expect(path.dirname(link)).toBe(shortSocketDir())
      const result = await acquireRuntimeSocket(home)
      expect(result).toMatchObject({ kind: 'acquired', endpoint: expected })
      if (result.kind === 'acquired') servers.push(result.server)
      // The socket file itself stays in the machine's folder.
      expect((await fs.lstat(paths.socket)).isSocket()).toBe(true)
      expect((await fs.stat(shortSocketDir())).mode & 0o077).toBe(0)

      // A tmp cleaner removed the link: a dialer puts it back.
      await fs.rm(link)
      expect(await ensureLocalEndpoint(home)).toBe(expected)
      await new Promise<void>((resolve, reject) => net.connect(expected).once('connect', function (this: net.Socket) { this.destroy(); resolve() }).once('error', reject))
      expect((await acquireRuntimeSocket(home)).kind).toBe('running')
    } finally {
      await fs.rm(link, { force: true })
    }
  })
})
