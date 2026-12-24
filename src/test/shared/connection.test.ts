// Two clients, one runtime: A on the local socket, B paired over the network.

import fs from 'node:fs'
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
    const info = await ws.b.connection.runtime.runtime.info()
    expect(info.runtimeId).toBe(ws.daemon.runtimeId)
    expect(info.clients.map((c) => c.device.name).sort()).toEqual(['A', 'B'])
  })

  it('a panel created in A appears in B', async () => {
    const id = ws.a.createPanel('terminal')
    await until(() => ws.b.document.getSnapshot().panels[id], 5_000, 'panel in B')
    expect(ws.b.document.getSnapshot().panels[id]!.type).toBe('terminal')
  })

  it('a removed device is cut off and told to pair again; the others stay', async () => {
    const devices = await ws.a.connection.runtime.pairing.list()
    const b = devices.find((device) => device.name === 'B')!
    await ws.a.connection.runtime.pairing.revoke({ deviceKey: b.publicKey })
    const state = await untilState(ws.b, 'refused')
    expect(connectionStatus(state, { version: '1.0.0', startsRuntime: false })).toEqual({
      title: 'Not paired', message: 'Pair again with a new code.', remedies: ['pair', 'close'],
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
    await ws.b.connection.runtime.runtime.stop()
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
