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

beforeEach(() => {
  installLogSink(() => {})
  dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'cate-ws-')))
  root = path.join(dir, 'w')
  fs.mkdirSync(root)
  triggers = []
  closed = []
  failOpen = null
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
      return { rpc, busy: work, clients: () => [], close: async () => { closed.push(entry.id) } }
    },
    triggers: () => triggers,
    held: () => false,
    log: createLogger('test'),
    lifetime: { graceMs: 400, leftGraceMs: 10, pollMs: 20 },
  })
}

/** A device's connection, with a channel to the workspace. */
async function join(id: string, device = 'laptop') {
  const [near, far] = duplexPair()
  linkOver(far, 'message', (workspaceId, channel) => workspaces.serve(workspaceId, channel))
  const link = linkOver(near, 'message')
  const port = link.open(id)
  const client = new RpcClient({ version: '1', identity: { client: { clientId: device, device: { name: device, publicKey: device }, features: [] } } })
  await client.attach(port)
  return { client, leave: () => port.close(), drop: () => link.close('dropped') }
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
