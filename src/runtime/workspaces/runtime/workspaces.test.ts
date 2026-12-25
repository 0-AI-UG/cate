import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createLifecycleBus } from '@kernel/lifecycle/contract'
import { createLogger, installLogSink } from '@kernel/log/contract'
import { linkOver } from '@kernel/rpc/contract'
import { RpcClient } from '@kernel/rpc/client'
import { RpcServer } from '@kernel/rpc/runtime'
import { duplexPair } from '../../../test/duplexPair'
import type { KeepRunningTrigger } from '../../daemon/contract'
import { createBusyRegistry, type BusyRegistry } from './busy'
import { createWorkspaces, type Workspaces } from './workspaces'
import { workspacesCapabilityImpl } from './workspacesCapability'
import { openWorkspacesFile } from './workspacesFile'

let dir: string
let root: string
let workspaces: Workspaces
let file: ReturnType<typeof openWorkspacesFile>
let triggers: KeepRunningTrigger[]
let work: BusyRegistry
let closed: string[]
let failOpen: Error | null
/** What starting and closing a workspace wait for. */
let starting: Promise<void>
let closing: Promise<void>
let started: string[]

beforeEach(() => {
  installLogSink(() => {})
  dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'cate-ws-')))
  root = path.join(dir, 'w')
  fs.mkdirSync(root)
  triggers = []
  closed = []
  failOpen = null
  starting = closing = Promise.resolve()
  started = []
  workspaces = serve()
})

afterEach(async () => {
  await workspaces.closeAll()
  file.dispose()
  installLogSink(null)
  fs.rmSync(dir, { recursive: true, force: true })
})

function serve(): Workspaces {
  file = openWorkspacesFile(path.join(dir, 'workspaces.json'))
  return createWorkspaces({
    file,
    async openWorkspace(entry) {
      if (failOpen) throw failOpen
      const rpc = new RpcServer({ version: '1', lifecycle: createLifecycleBus() })
      work = createBusyRegistry()
      return { rpc, busy: work, clients: () => [], start: async () => { started.push(entry.id); await starting }, close: async () => { closed.push(entry.id); await closing } }
    },
    triggers: () => triggers,
    held: () => false,
    log: createLogger('test'),
    lifetime: { graceMs: 400, leftGraceMs: 10, pollMs: 20 },
    closeDeadlineMs: 50,
  })
}

/** A link to the machine, as a connection has one. */
function connect() {
  const [near, far] = duplexPair()
  linkOver(far, 'message', (workspaceId, channel) => workspaces.serve(workspaceId, channel))
  return linkOver(near, 'message')
}

/** A device's connection, with a channel to the workspace. */
async function join(id: string, device = 'laptop') {
  const link = connect()
  const port = link.open(id)
  const client = clientOf(device)
  await client.attach(port)
  return { client, leave: () => port.close(), drop: () => link.close('dropped') }
}

const clientOf = (device: string) =>
  new RpcClient({ version: '1', identity: { client: { clientId: device, device: { name: device, publicKey: device }, features: [] } } })

/** Holds up what waits for `promise` until `release`. */
function hold() {
  let release!: () => void
  const promise = new Promise<void>((resolve) => { release = resolve })
  return { promise, release }
}

const isOpen = (id: string) => workspaces.list().find((w) => w.id === id)!.open
const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))

describe('how long a workspace stays open', () => {
  it('opens for a channel, and closes at once when the last client left on purpose', async () => {
    const { id } = await workspaces.add(root)
    expect(isOpen(id)).toBe(false)
    const [one, two] = [await join(id), await join(id, 'phone')]
    expect(isOpen(id)).toBe(true)
    one.leave()
    await pause(100)
    expect(isOpen(id)).toBe(true)
    two.leave()
    await vi.waitFor(() => expect(isOpen(id)).toBe(false), 300)
    expect(closed).toEqual([id])
  })

  it('waits out the grace when the connection dropped, and stays for one that comes back', async () => {
    const { id } = await workspaces.add(root)
    const first = await join(id)
    first.drop()
    await pause(150)
    expect(isOpen(id)).toBe(true)
    const second = await join(id)
    await pause(500)
    expect(isOpen(id)).toBe(true)
    second.drop()
    await vi.waitFor(() => expect(isOpen(id)).toBe(false), 1_000)
  })

  it('stays while keepRunningWhile holds for its own work, and closes after it', async () => {
    const { id } = await workspaces.add(root)
    triggers = ['agents']
    const { leave } = await join(id)
    let busy = true
    work.contribute('agents', () => busy, () => [{ kind: 'agents', label: 'Claude' }])
    leave()
    await pause(200)
    expect(isOpen(id)).toBe(true)
    busy = false
    await vi.waitFor(() => expect(isOpen(id)).toBe(false), 1_000)
  })
})

describe('a channel that ends before its workspace is open', () => {
  /** Opens a channel, says hello and returns its link while nothing is served. */
  const knock = (id: string) => {
    const link = connect()
    const port = link.open(id)
    void clientOf('laptop').attach(port).catch(() => {})
    return { leave: () => port.close(), drop: () => link.close('dropped') }
  }

  it('closes it at once after opening when the client left on purpose, and waits out the grace when it dropped', async () => {
    const { id } = await workspaces.add(root)
    for (const [how, open] of [['leave', false], ['drop', true]] as const) {
      const start = hold()
      starting = start.promise
      started = []
      const client = knock(id)
      await vi.waitFor(() => expect(started).toEqual([id]))
      client[how]()
      await pause(20)
      start.release()
      await pause(150)
      expect(isOpen(id)).toBe(open)
    }
    await vi.waitFor(() => expect(isOpen(id)).toBe(false), 1_000)
  })

  it('does not open it when it ended before the opening began', async () => {
    const { id } = await workspaces.add(root)
    await join(id)
    const close = hold()
    closing = close.promise
    const done = workspaces.close(id)
    knock(id).leave()
    await pause(10)
    close.release()
    await done
    await pause(50)
    expect(isOpen(id)).toBe(false)
    expect(started).toEqual([id])
  })
})

describe('closing', () => {
  it('waits for a stuck close up to the deadline; it stays open, counted and shut until it did close', async () => {
    const { id } = await workspaces.add(root)
    fs.mkdirSync(path.join(root, 'inner'))
    await join(id)
    const close = hold()
    closing = close.promise
    await workspaces.close(id)
    expect(isOpen(id)).toBe(true)
    expect(workspaces.openCount()).toBe(1)
    expect(workspaces.busy()).toBe(true)
    await expect(join(id)).rejects.toMatchObject({ code: 'rejected', message: 'w is still closing. Try again in a moment.' })
    await expect(workspaces.remove(id, true)).rejects.toThrow('still closing')
    await expect(workspaces.add(path.join(root, 'inner'))).rejects.toThrow('is inside the workspace')
    close.release()
    await vi.waitFor(() => expect(isOpen(id)).toBe(false))
    expect(workspaces.openCount()).toBe(0)
    await join(id)
    expect(closed).toEqual([id])
  })

  it('waits no longer than that for an opening that hangs', async () => {
    const { id } = await workspaces.add(root)
    const start = hold()
    starting = start.promise
    const joining = join(id)
    await vi.waitFor(() => expect(started).toEqual([id]))
    await workspaces.close(id)
    expect(isOpen(id)).toBe(true)
    start.release()
    await expect(joining).rejects.toThrow('w was closed.')
    await vi.waitFor(() => expect(isOpen(id)).toBe(false))
    expect(closed).toEqual([id])
  })

  it('tells why an opening failed also when closing what it left hangs', async () => {
    const { id } = await workspaces.add(root)
    starting = Promise.reject(new Error('broken'))
    starting.catch(() => {})
    const close = hold()
    closing = close.promise
    await expect(join(id)).rejects.toThrow('broken')
    expect(isOpen(id)).toBe(true)
    close.release()
    await vi.waitFor(() => expect(isOpen(id)).toBe(false))
  })

  it('a caller during it is refused and opens nothing again', async () => {
    const { id } = await workspaces.add(root)
    await join(id)
    const close = hold()
    closing = close.promise
    const done = workspaces.close(id)
    const caller = new RpcClient({ version: '1', identity: { caller: { token: `${id}.x` } } })
    await expect(caller.attach(connect().open(id))).rejects.toThrow('unknown or revoked')
    close.release()
    await done
    await pause(20)
    expect(started).toEqual([id])
  })
})

describe('the list', () => {
  it('keeps workspaces, names and when they were open, and tells watchers of each change', async () => {
    const seen: string[] = []
    workspaces.watch((list) => seen.push(list.map((w) => `${w.name}${w.open ? '*' : ''}`).join()))
    const { id } = await workspaces.add(root)
    expect(await workspaces.add(path.join(root, '..', 'w'))).toEqual({ id })
    workspaces.rename(id, ' Mine ')
    await join(id)
    await workspaces.close(id)
    expect(seen.filter((names, i) => names !== seen[i - 1])).toEqual(['', 'w', 'Mine', 'Mine*', 'Mine'])
    await workspaces.closeAll()
    file.dispose()

    workspaces = serve()
    const [entry] = workspaces.list()
    expect(entry).toMatchObject({ id, root, name: 'Mine', open: false, work: [], devices: [] })
    expect(entry.lastOpenedAt).toBeGreaterThan(0)
  })

  it('names who is in a workspace, and takes an open one off only when told to stop it', async () => {
    const { id } = await workspaces.add(root)
    const { client } = await join(id)
    expect(workspaces.list()[0].devices).toEqual([{ name: 'laptop', publicKey: 'laptop' }])
    await expect(workspaces.remove(id, false)).rejects.toMatchObject({ code: 'dirty' })
    await workspaces.remove(id, true)
    expect(workspaces.list()).toEqual([])
    expect(closed).toEqual([id])
    // Whoever was in it learns that it is gone.
    expect(client.refusal).toMatchObject({ code: 'gone', message: 'w was closed.' })
    await expect(join(id)).rejects.toMatchObject({ code: 'gone' })
  })

  it('opens a workspace no more once taking it off began', async () => {
    const { id } = await workspaces.add(root)
    await join(id)
    const close = hold()
    closing = close.promise
    void workspaces.close(id)
    // Waits for the close before the removal does.
    const joining = join(id)
    joining.catch(() => {})
    await pause(10)
    const removing = workspaces.remove(id, true)
    close.release()
    await removing
    await expect(joining).rejects.toMatchObject({ code: 'gone', message: 'This workspace is not on this machine.' })
    expect(started).toEqual([id])
    expect(workspaces.list()).toEqual([])
  })

  it('refuses a nested workspace while the outer one is still starting', async () => {
    const inner = path.join(root, 'inner')
    fs.mkdirSync(inner)
    const { id } = await workspaces.add(root)
    const nested = await workspaces.add(inner)
    const start = hold()
    starting = start.promise
    const outer = join(id)
    await vi.waitFor(() => expect(started).toEqual([id]))
    await expect(join(nested.id)).rejects.toThrow(`${inner} is inside the workspace ${root}`)
    start.release()
    await outer
    expect(started).toEqual([id])
  })

  it('refuses what is no folder, and a folder that has gone since', async () => {
    await expect(workspaces.add(path.join(dir, 'nope'))).rejects.toThrow(/is not a folder/)
    const { id } = await workspaces.add(root)
    fs.rmSync(root, { recursive: true })
    await expect(join(id)).rejects.toThrow(/does not exist/)
  })

  it('opens again after a failed opening', async () => {
    const { id } = await workspaces.add(root)
    failOpen = new Error('broken')
    await expect(join(id)).rejects.toThrow('broken')
    expect(isOpen(id)).toBe(false)
    failOpen = null
    await join(id)
    expect(isOpen(id)).toBe(true)
  })
})

it('lists and creates folders of the machine', async () => {
  const { listFolders, createFolder } = workspacesCapabilityImpl(workspaces)
  const ctx = {} as never
  fs.mkdirSync(path.join(root, 'b'))
  fs.mkdirSync(path.join(root, '.hidden'))
  fs.writeFileSync(path.join(root, 'file'), '')
  expect(await createFolder({ path: path.join(root, 'a dir', 'deep') }, ctx)).toEqual({ path: path.join(root, 'a dir', 'deep') })
  expect(await listFolders({ path: root }, ctx)).toEqual({ path: root, dirs: ['a dir', 'b', '.hidden'] })
  expect((await listFolders({ path: '~' }, ctx)).path).toBe(fs.realpathSync(os.homedir()))
  await expect(async () => listFolders({ path: path.join(root, 'nope') }, ctx)).rejects.toThrow(/is not a folder/)
})
