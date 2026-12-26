import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { spawn } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { apiCapability } from '@kernel/api/contract'
import { linkOver } from '@kernel/rpc/contract'
import { RpcClient, createCapabilityProxy } from '@kernel/rpc/client'
import { createLogger, installLogSink } from '@kernel/log/contract'
import { RUNTIME_STOP_DEADLINE_MS } from '@runtime/data/contract'
import { encodePublicKey, generateKeyPair } from '@runtime/security/contract'
import { settingsCapability } from '@kernel/settings/contract'
import { powerCapability } from '@runtime/power/contract'
import { workspacesCapability, type WorkspaceEntry } from '@runtime/workspaces/contract'
import { documentCapability, type DocOp } from '@workspace/document/contract'
import { processCapability } from '@services/terminal/contract'
import { workspaceCapability } from '@workspace/lifecycle/contract'
import { pidAlive, socketAnswers } from '@runtime/data/node'
import { dialLocal } from '@runtime/transports/node'
import { connectMachine, type MachineClient } from '../../test/machineClient'
import { RUNTIME_VERSION, runtimeCapability } from './contract'
import { serveMachine, type Daemon, type ServeOptions } from './entry'

// Short paths: a Unix socket path must fit in ~104 bytes.
let tmp: string
let cateHome: string
let root: string
const daemons: Daemon[] = []

beforeEach(() => {
  installLogSink(() => {})
  tmp = fs.realpathSync(fs.mkdtempSync('/tmp/cate-d-'))
  cateHome = path.join(tmp, 'h')
  root = path.join(tmp, 'w')
  fs.mkdirSync(root)
})

afterEach(async () => {
  for (const d of daemons.splice(0)) await d.stop({ kind: 'signal' })
  installLogSink(null)
  fs.rmSync(tmp, { recursive: true, force: true })
})

async function start(options: ServeOptions = {}): Promise<Daemon> {
  const result = await serveMachine({ cateHome, log: createLogger('test'), sleeps: true, ...options })
  if (result.kind !== 'serving') throw new Error('expected to serve')
  daemons.push(result.daemon)
  return result.daemon
}

/** Another folder beside `root`. */
function folder(name: string): string {
  const dir = path.join(tmp, name)
  fs.mkdirSync(dir)
  return dir
}

const PHONE = { clientId: 'c2', name: 'phone', publicKey: 'fp2' }
// Far beyond a test: only leaving on purpose can end something in time.
const NEVER = { lifetime: { graceMs: 60_000 } }

const worktree = (id: string) => ({ kind: 'setWorktree', worktree: { id, path: path.join(root, 'x'), color: 'blue', status: 'ready' } }) as const

/** A step of the workspace's close that never finishes. */
const stuckClose: ServeOptions['beforeStart'] = (workspace) => {
  workspace.terminal.shutdown = () => new Promise<void>(() => {})
}

/** A `cate` process with this token on a workspace's channel, or the machine's. */
async function callerIn(daemon: Daemon, id: string | null, token: string): Promise<RpcClient> {
  const link = linkOver(await dialLocal(daemon.endpoint), 'stream')
  const caller = new RpcClient({ version: RUNTIME_VERSION, identity: { caller: { token } } })
  await caller.attach(id === null ? link.machine : link.open(id))
  return caller
}

const entryOf = async (client: MachineClient, id: string): Promise<WorkspaceEntry | undefined> => {
  for await (const list of client.cap(workspacesCapability).watch()) return list.find((w) => w.id === id)
  return undefined
}

describe.skipIf(process.platform === 'win32')('the machine', () => {
  it('serves runtime.info over the local socket and writes runtime.json', async () => {
    const daemon = await start()
    expect(daemon.endpoint).toBe(path.join(cateHome, 'machine', 'runtime.sock'))
    expect(fs.statSync(daemon.endpoint).mode & 0o777).toBe(0o600)

    const client = await connectMachine(daemon.endpoint)
    expect(await client.cap(runtimeCapability).info()).toMatchObject({
      machineId: daemon.machineId,
      pid: process.pid,
      clients: [{ clientId: 'c1', device: { name: 'laptop', publicKey: 'fp' } }],
    })
    const written = JSON.parse(fs.readFileSync(daemon.paths.runtimeInfo, 'utf-8'))
    expect(written).toMatchObject({ machineId: daemon.machineId, pid: process.pid, endpoints: { local: daemon.endpoint } })
  })

  it('a second serve for the same home finds the socket held', async () => {
    await start()
    expect(await serveMachine({ cateHome, log: createLogger('test') })).toMatchObject({ kind: 'running' })
  })

  it('runtime.stop stops the daemon and removes its socket', async () => {
    const daemon = await start()
    const client = await connectMachine(daemon.endpoint)
    await client.cap(runtimeCapability).stop()
    await expect(daemon.stopped).resolves.toEqual({ kind: 'stop' })
    expect(fs.existsSync(daemon.endpoint)).toBe(false)
    // The machine can be served again.
    await start()
  })

  it('stops once nothing is open and the last client left', async () => {
    const daemon = await start(NEVER)
    const client = await connectMachine(daemon.endpoint)
    await client.openFolder(root)
    client.leave()
    await expect(daemon.stopped).resolves.toEqual({ kind: 'idle' })
  })

  it('stops after the grace period when the last client dropped', async () => {
    const daemon = await start({ lifetime: { graceMs: 100 } })
    const client = await connectMachine(daemon.endpoint)
    await client.openFolder(root)
    await new Promise((r) => setTimeout(r, 200))
    expect(daemon.workspaces.openCount()).toBe(1)
    client.link.close('dropped')
    await expect(daemon.stopped).resolves.toEqual({ kind: 'idle' })
  })

  it('stays with network access on, and stops once it is turned off', async () => {
    const daemon = await start({ lifetime: { graceMs: 50 }, lan: { host: '127.0.0.1', port: 0, advertise: false, addresses: () => [] } })
    let stopped = false
    void daemon.stopped.then(() => { stopped = true })
    const client = await connectMachine(daemon.endpoint)
    await client.cap(settingsCapability).set({ key: 'runtimeNetwork', value: 'sameNetwork' })
    await client.openFolder(root)
    client.leave()
    await vi.waitFor(() => expect(daemon.workspaces.openCount()).toBe(0), 5_000)
    await new Promise((r) => setTimeout(r, 300))
    expect(stopped).toBe(false)
    daemon.settings.set('runtimeNetwork', 'off')
    await expect(daemon.stopped).resolves.toEqual({ kind: 'idle' })
  })

  it.runIf(process.platform === 'darwin')('keeps the screen on with a request as soon as the setting says so', async () => {
    // Stands in for the system's `caffeinate` and notes how it was started.
    const bin = folder('bin')
    const calls = path.join(tmp, 'caffeinate-calls')
    fs.writeFileSync(path.join(bin, 'caffeinate'), `#!/bin/sh\necho "$1" >> '${calls}'\nexec sleep 60\n`, { mode: 0o755 })
    vi.stubEnv('PATH', `${bin}:${process.env.PATH}`)
    try {
      const client = await connectMachine((await start()).endpoint)
      const started = () => fs.existsSync(calls) ? fs.readFileSync(calls, 'utf8').trim().split('\n') : []
      await client.cap(powerCapability).set({ duration: 30 })
      await vi.waitFor(() => expect(started()).toEqual(['-i']))
      await client.cap(settingsCapability).set({ key: 'keepScreenOn', value: true })
      await vi.waitFor(() => expect(started()).toEqual(['-i', '-d']), 3000)
    } finally {
      vi.unstubAllEnvs()
    }
  })

  it('waits for the daemon that last served this home to exit before serving it', async () => {
    // A stopping daemon closes its socket first and lets go of its files
    // last: its successor must not overlap it.
    const dir = path.join(cateHome, 'machine')
    fs.mkdirSync(dir, { recursive: true })
    const program = path.join(tmp, 'runtime.cjs')
    fs.writeFileSync(program, "process.on('SIGTERM', () => {}); console.log('up'); setTimeout(() => {}, 400)")
    const previous = spawn(process.execPath, [program])
    await new Promise<void>((resolve) => previous.stdout.once('data', () => resolve()))
    let exitedAt = 0
    previous.once('exit', () => { exitedAt = Date.now() })
    fs.writeFileSync(path.join(dir, 'runtime.json'), JSON.stringify({
      machineId: 'm', pid: previous.pid, version: '0', endpoints: { local: path.join(dir, 'runtime.sock') },
    }))
    await start()
    expect(exitedAt).toBeGreaterThan(0)
  })

  it('a stale runtime.json whose pid is another process does not block', async () => {
    const dir = path.join(cateHome, 'machine')
    fs.mkdirSync(dir, { recursive: true })
    fs.writeFileSync(path.join(dir, 'runtime.json'), JSON.stringify({
      machineId: 'm', pid: process.pid, version: '0', endpoints: { local: path.join(dir, 'runtime.sock') },
    }))
    await start()
  })

  it('binds the socket before a slow process preparation finishes', async () => {
    let release!: () => void
    const started = Date.now()
    const serving = start({ prepareProcess: () => new Promise<void>((resolve) => { release = resolve; setTimeout(resolve, 8_000) }) })
    const endpoint = path.join(cateHome, 'machine', 'runtime.sock')
    await vi.waitFor(async () => expect(await socketAnswers(endpoint, 200)).toBe(true), { timeout: 1_000, interval: 50 })
    expect(Date.now() - started).toBeLessThan(1_000)
    await vi.waitFor(() => expect(release).toBeTypeOf('function'))
    release()
    await serving
  }, 15_000)

  it('a stuck close loses no document change, and the stop ends at its deadline', async () => {
    const daemon = await start({ beforeStart: stuckClose })
    const client = await connectMachine(daemon.endpoint)
    const { id } = await client.openFolder(root)
    const workspace = daemon.workspace(id)!
    workspace.document.apply(worktree('wt-last'))
    const publicKey = encodePublicKey(generateKeyPair().publicKey)
    daemon.pairing.connected({ name: 'phone', publicKey })
    const started = Date.now()
    void daemon.stop({ kind: 'signal' })
    // The deadline could cut the stop off from here on.
    await vi.waitFor(() => {
      const devices = JSON.parse(fs.readFileSync(daemon.paths.devices, 'utf8')) as { devices: { publicKey: string }[] }
      expect(devices.devices.map((d) => d.publicKey)).toContain(publicKey)
      const saved = JSON.parse(fs.readFileSync(workspace.paths.document, 'utf8')) as { document: { worktrees: Record<string, unknown> } }
      expect(Object.keys(saved.document.worktrees)).toContain('wt-last')
    })
    await expect(daemon.stopped).resolves.toEqual({ kind: 'signal' })
    expect(Date.now() - started).toBeGreaterThanOrEqual(RUNTIME_STOP_DEADLINE_MS - 50)
  }, RUNTIME_STOP_DEADLINE_MS + 10_000)

  it('removes temporary files a forced exit left', async () => {
    const first = await start()
    const { id } = await (await connectMachine(first.endpoint)).openFolder(root)
    const dirs = [first.paths.dir, first.workspace(id)!.paths.dir]
    await first.stop({ kind: 'signal' })
    const strays = dirs.map((dir) => path.join(dir, 'state.json.0f8fad5b-d9cb-469f-a165-70867728950e.tmp'))
    for (const stray of strays) fs.writeFileSync(stray, '{')
    await (await connectMachine((await start()).endpoint)).open(id)
    expect(strays.filter((stray) => fs.existsSync(stray))).toEqual([])
  })
})

describe.skipIf(process.platform === 'win32')('workspaces of a machine', () => {
  it('serves two over one connection, each with its own document and terminals', async () => {
    const daemon = await start()
    const client = await connectMachine(daemon.endpoint)
    const one = await client.openFolder(root)
    const two = await client.openFolder(folder('w2'))
    expect(daemon.rpc.connections()).toHaveLength(1)

    for (const { rpc } of [one, two]) await createCapabilityProxy(rpc, workspaceCapability).setTrust({ trusted: true })
    const op = { ...worktree('only-one'), opId: { clientId: 'c1', counter: 1 } } as DocOp
    await createCapabilityProxy(one.rpc, documentCapability).apply({ op })
    expect(Object.keys(daemon.workspace(one.id)!.document.get().worktrees)).toContain('only-one')
    expect(Object.keys(daemon.workspace(two.id)!.document.get().worktrees)).not.toContain('only-one')

    const shell = createCapabilityProxy(one.rpc, processCapability)
    const { id } = await shell.spawn({ cols: 80, rows: 24, launch: { kind: 'command', params: { executable: '/bin/sleep', args: ['30'] } } })
    expect((await shell.list()).map((p) => p.id)).toEqual([id])
    expect(await createCapabilityProxy(two.rpc, processCapability).list()).toEqual([])
  })

  it('one whose opening throws is refused, and the other works on', async () => {
    const bad = folder('bad')
    const daemon = await start({ beforeStart: (workspace) => { if (workspace.root === bad) throw new Error('broken state') } })
    const client = await connectMachine(daemon.endpoint)
    const good = await client.openFolder(root)
    await expect(client.openFolder(bad)).rejects.toThrow(/broken state/)
    expect(await createCapabilityProxy(good.rpc, workspaceCapability).info()).toMatchObject({ root })
    expect(daemon.workspaces.openCount()).toBe(1)
  })

  it('one whose closing throws or hangs holds up nobody, and the other works on', async () => {
    const [throws, hangs] = [folder('throws'), folder('hangs')]
    const daemon = await start({
      closeDeadlineMs: 200,
      beforeStart: (workspace) => {
        if (workspace.root === throws) workspace.close = () => Promise.reject(new Error('cannot close'))
        if (workspace.root === hangs) workspace.close = () => new Promise<void>(() => {})
      },
    })
    const client = await connectMachine(daemon.endpoint)
    const good = await client.openFolder(root)
    for (const dir of [throws, hangs]) {
      const { id } = await client.openFolder(dir)
      await client.cap(workspacesCapability).close({ id })
      // One that hangs is open until it did close.
      expect((await entryOf(client, id))?.open).toBe(dir === hangs)
    }
    expect(daemon.workspaces.openCount()).toBe(2)
    expect(await createCapabilityProxy(good.rpc, workspaceCapability).info()).toMatchObject({ root })
  })

  it('ends terminals also when another step of closing hangs', async () => {
    const daemon = await start({
      closeDeadlineMs: 200,
      beforeStart: (workspace) => { workspace.document.flush = () => new Promise<void>(() => {}) },
    })
    const client = await connectMachine(daemon.endpoint)
    const { id, rpc } = await client.openFolder(root)
    await createCapabilityProxy(rpc, workspaceCapability).setTrust({ trusted: true })
    const { pid } = await createCapabilityProxy(rpc, processCapability)
      .spawn({ cols: 80, rows: 24, launch: { kind: 'command', params: { executable: '/bin/sleep', args: ['30'] } } })
    expect(pidAlive(pid)).toBe(true)
    await client.cap(workspacesCapability).close({ id })
    await vi.waitFor(() => expect(pidAlive(pid)).toBe(false))
  })

  it('a caller\'s token reaches only its own workspace', async () => {
    const daemon = await start()
    const client = await connectMachine(daemon.endpoint)
    const one = (await client.openFolder(root)).id
    const two = (await client.openFolder(folder('w2'))).id
    const { token } = daemon.workspace(one)!.tokens.issue({ kind: 'cli' })
    const caller = await callerIn(daemon, one, token)
    await expect(createCapabilityProxy(caller, apiCapability).call({ method: 'cate.version' })).resolves.toEqual(expect.any(Number))
    await expect(callerIn(daemon, two, token)).rejects.toThrow(/unknown or revoked/)
    // Nor the machine, nor a workspace that is not open.
    await expect(callerIn(daemon, null, token)).rejects.toThrow(/only its own workspace/)
    await client.cap(workspacesCapability).close({ id: one })
    await expect(callerIn(daemon, one, token)).rejects.toThrow()
    expect(daemon.workspace(one)).toBeUndefined()
  })

  it('a setting changed on the machine takes effect in every open one', async () => {
    const daemon = await start()
    const client = await connectMachine(daemon.endpoint)
    const calls = []
    for (const dir of [root, folder('w2')]) {
      const { id } = await client.openFolder(dir)
      const caller = await callerIn(daemon, id, daemon.workspace(id)!.tokens.issue({ kind: 'cli' }).token)
      calls.push(() => createCapabilityProxy(caller, apiCapability).call({ method: 'cate.panel.list' }))
    }
    for (const list of calls) await expect(list()).resolves.toEqual([])
    await client.cap(settingsCapability).set({ key: 'cliEnabled', value: false })
    for (const list of calls) await expect(list()).rejects.toThrow(/cli-disabled/)
  })

  it('leaving names the commands that would end: not while agents finish, another device or a keep-awake request keeps it', async () => {
    const daemon = await start(NEVER)
    const client = await connectMachine(daemon.endpoint)
    const { id } = await client.openFolder(root)
    const { busy } = daemon.workspace(id)!
    busy.contribute('agents', () => true, () => [{ kind: 'agents', label: 'Claude' }])
    busy.contribute('commands', () => true, () => [{ kind: 'commands', label: 'npm run dev' }])
    const { whenLeft } = client.cap(workspacesCapability)
    // Agents finish on their own, so only the command is named.
    expect(await whenLeft({ id })).toEqual({ stops: true, otherDevices: [], work: [{ kind: 'commands', label: 'npm run dev' }] })

    await client.cap(powerCapability).set({ duration: 30 })
    expect((await whenLeft({ id })).stops).toBe(false)
    await client.cap(powerCapability).set({ duration: false })
    expect((await whenLeft({})).stops).toBe(true)

    await (await connectMachine(daemon.endpoint, PHONE)).open(id)
    expect(await whenLeft({ id })).toMatchObject({ stops: false, otherDevices: ['phone'] })
  })

  it('a server closes a workspace nobody is in, unless a program runs in it', async () => {
    const daemon = await start({ ...NEVER, sleeps: false })
    const client = await connectMachine(daemon.endpoint)
    const { id } = await client.openFolder(root)
    const { whenLeft } = client.cap(workspacesCapability)
    expect((await whenLeft({ id })).stops).toBe(true)
    vi.spyOn(daemon.workspace(id)!.terminal, 'busy').mockReturnValue(true)
    expect((await whenLeft({ id })).stops).toBe(false)
  })

  it('refuses a folder inside or around an open one until that is closed', async () => {
    const daemon = await start()
    const client = await connectMachine(daemon.endpoint)
    const { id } = await client.openFolder(root)
    const inner = path.join(root, 'sub')
    fs.mkdirSync(inner)
    const { add, close } = client.cap(workspacesCapability)
    const refused = await add({ root: inner }).then(() => null, (err: { message: string; data?: unknown }) => err)
    expect(refused?.message).toBe(`${inner} is inside the workspace ${root}, which is already open. Only one of them can be open at a time.`)
    expect(refused?.data).toEqual({ nested: { id, root, inside: true } })
    await expect(add({ root: tmp })).rejects.toThrow(`${tmp} contains the workspace ${root}`)
    await close({ id })
    await client.openFolder(inner)
    // Opening the outer one again is refused in turn.
    await expect(client.open(id)).rejects.toThrow('contains the workspace')
  })

  it('a sibling folder sharing a name prefix is a different workspace', async () => {
    const client = await connectMachine((await start()).endpoint)
    const { id } = await client.openFolder(root)
    expect((await client.openFolder(folder('w-2'))).id).not.toBe(id)
  })

  it('takes no trust, document or settings from files a repository ships', async () => {
    const first = await start()
    const client = await connectMachine(first.endpoint)
    const { id, rpc } = await client.openFolder(root)
    await createCapabilityProxy(rpc, workspaceCapability).setTrust({ trusted: true })
    await client.cap(settingsCapability).set({ key: 'cliBrowserPasswordsEnabled', value: true })
    first.workspace(id)!.document.apply(worktree('wt'))
    const { paths } = first.workspace(id)!
    await first.stop({ kind: 'signal' })
    // The same files, committed into the folder; the machine knows nothing of it.
    const saved = [paths.trust, paths.document, first.paths.settings].map((file) => [path.basename(file), fs.readFileSync(file)] as const)
    fs.rmSync(cateHome, { recursive: true, force: true })
    const shipped = path.join(root, '.cate')
    fs.mkdirSync(shipped, { recursive: true })
    for (const [name, bytes] of saved) fs.writeFileSync(path.join(shipped, name), bytes)

    const daemon = await start()
    const again = await connectMachine(daemon.endpoint)
    const cloned = await again.openFolder(root)
    expect((await createCapabilityProxy(cloned.rpc, workspaceCapability).getTrust()).trusted).toBe(false)
    expect((await again.cap(settingsCapability).getAll()).cliBrowserPasswordsEnabled).toBe(false)
    expect(Object.keys(daemon.workspace(cloned.id)!.document.get().worktrees)).not.toContain('wt')
  })
})
