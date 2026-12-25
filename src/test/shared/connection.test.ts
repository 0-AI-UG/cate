// Two clients, one runtime: A on the local socket, B paired over the network.

import fs from 'node:fs'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { connectionStatus } from '@client/connections'
import type { TerminalSnapshot } from '@panels/terminal/contract'
import { startSharedWorkspace, until, untilState, type SharedWorkspace } from '../sharedWorkspace'

let ws: SharedWorkspace

beforeEach(async () => { ws = await startSharedWorkspace() })
afterEach(async () => { await ws?.stop() })

describe.skipIf(process.platform === 'win32')('shared workspace: connection', () => {
  it('both clients reach the same runtime and see each other', async () => {
    expect(ws.a.connection.state.kind).toBe('connected')
    expect(ws.b.connection.state.kind).toBe('connected')
    const info = await ws.b.machine.api.runtime.info()
    expect(info.machineId).toBe(ws.daemon.machineId)
    expect(info.clients.map((c) => c.device.name).sort()).toEqual(['A', 'B'])
  })

  it('a client is told who is connected to the machine as devices come and go', async () => {
    let names: string[] = []
    const watch = ws.a.machine.api.runtime.clients()
    watch.onEvent((clients) => { names = clients.map((c) => c.device.name).sort() })
    await until(() => names.length === 2 || undefined, 5_000, 'both')
    await ws.join('C', 'paired')
    await until(() => names.join() === 'A,B,C' || undefined, 10_000, 'C came')
    const devices = await ws.a.machine.api.pairing.list()
    await ws.a.machine.api.pairing.revoke({ deviceKey: devices.find((device) => device.name === 'C')!.publicKey })
    await until(() => names.join() === 'A,B' || undefined, 5_000, 'C left')
    watch.cancel()
  })

  it('a panel created in A appears in B', async () => {
    const id = ws.a.createPanel('terminal')
    await until(() => ws.b.document.getSnapshot().panels[id], 5_000, 'panel in B')
    expect(ws.b.document.getSnapshot().panels[id]!.type).toBe('terminal')
  })

  it('a removed device is cut off and told to pair again; the others stay', async () => {
    const devices = await ws.a.machine.api.pairing.list()
    const b = devices.find((device) => device.name === 'B')!
    await ws.a.machine.api.pairing.revoke({ deviceKey: b.publicKey })
    const state = await untilState(ws.b, 'refused')
    expect(connectionStatus(state, { version: '1.0.0', startsRuntime: false })).toEqual({
      title: 'Not paired', message: 'Pair again with a new code.', remedies: ['pair'],
    })
    expect(ws.a.connection.state.kind).toBe('connected')
  })

  it('a terminal B opens in a worktree A made runs there', async () => {
    const worktree = await ws.a.connection.runtime.vcs.worktreeCreate({ branch: 'feature' })
    await until(() => ws.b.document.getSnapshot().worktrees[worktree.id]?.status === 'ready' || undefined, 5_000, 'worktree in B')
    const id = ws.b.createPanel('terminal', { worktreeId: worktree.id })
    await ws.a.session<TerminalSnapshot>(id).until((s) => s.status === 'running')
    const { process } = ws.a.connection.runtime
    const terminal = (await process.list()).find((t) => t.panelId === id)!
    expect(fs.realpathSync((await process.cwd({ id: terminal.id }))!)).toBe(fs.realpathSync(worktree.path))
  }, 30_000)
})

describe.skipIf(process.platform === 'win32')('shared workspace: stopping the runtime', () => {
  it('a deliberate stop leaves both clients stopped, even once the runtime is back, until each starts again', async () => {
    await ws.b.machine.api.runtime.stop()
    for (const c of [ws.a, ws.b]) await untilState(c, 'stopped')
    // Someone starts it again; neither client reconnects on its own.
    await ws.restartRuntime()
    await new Promise((r) => setTimeout(r, 500))
    expect([ws.a.connection.state.kind, ws.b.connection.state.kind]).toEqual(['stopped', 'stopped'])
    for (const c of [ws.a, ws.b]) {
      c.connection.retryNow()
      await untilState(c, 'connected')
    }
  })

  it('a runtime that goes away without a stop (a crash, an update) is reconnected to', async () => {
    await ws.restartRuntime()
    for (const c of [ws.a, ws.b]) await untilState(c, 'connected', 15_000)
  }, 30_000)
})

describe.skipIf(process.platform === 'win32')('shared workspace: several workspaces of a machine', () => {
  const addFolder = async (name: string) => {
    const root = path.join(path.dirname(ws.root), name)
    fs.mkdirSync(root)
    const { id } = await ws.a.machine.api.workspaces.add({ root })
    return { root, id }
  }

  it('share one connection, and both resume after it drops', async () => {
    const other = ws.b.open((await addFolder('other')).id)
    await untilState(other, 'connected')
    expect(other.machine).toBe(ws.b.machine)
    expect((await ws.a.machine.api.runtime.info()).clients.map((c) => c.device.name).sort()).toEqual(['A', 'B'])
    await other.connection.runtime.workspace.setTrust({ trusted: true })
    const here = ws.b.createPanel('terminal')
    const there = other.createPanel('terminal')
    const sessions = [ws.b.session<TerminalSnapshot>(here), other.session<TerminalSnapshot>(there)]
    for (const session of sessions) await session.until((s) => s.status === 'running')

    ws.b.offline()
    for (const c of [ws.b, other]) await untilState(c, 'offline')
    const whileAway = ws.a.createPanel('terminal')
    ws.b.online()
    for (const c of [ws.b, other]) await untilState(c, 'connected')
    await until(() => ws.b.document.getSnapshot().panels[whileAway], 5_000, 'the panel made meanwhile')
    // Each session hears of what its own workspace does next.
    for (const [c, id, session] of [[ws.b, here, sessions[0]!], [other, there, sessions[1]!]] as const) {
      const { process } = c.connection.runtime
      await process.kill({ id: (await process.list()).find((t) => t.panelId === id)!.id })
      await session.until((s) => s.status !== 'running')
    }
  }, 40_000)

  it('one that is refused or closed leaves the others working', async () => {
    const closed = ws.b.open((await addFolder('closed')).id)
    await untilState(closed, 'connected')
    const missing = await addFolder('missing')
    fs.rmdirSync(missing.root)
    const refused = ws.b.open(missing.id)
    expect(await untilState(refused, 'refused')).toMatchObject({ message: expect.stringContaining('does not exist') })
    await ws.a.machine.api.workspaces.close({ id: closed.connection.idOnMachine })
    await untilState(closed, 'stopped')

    expect(ws.b.connection.state.kind).toBe('connected')
    const panel = ws.b.createPanel('terminal')
    await until(() => ws.a.document.getSnapshot().panels[panel], 5_000, 'panel in A')
  }, 30_000)
})
