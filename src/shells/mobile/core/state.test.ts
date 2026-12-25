import { expect, it } from 'vitest'
import { registerPanelDefinitions } from '@client/host'
import type { WorkspaceConnection } from '@client/connections'
import { BUILT_IN_BY_ID, DEFAULT_DARK_THEME_ID } from '@kernel/interaction/contract'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { MAIN_WINDOW } from '@workspace/document/contract'
import { worktreeColor } from '@workspace/repository/contract'
import { add, attachTestWorkspace, buildDocument } from '../../../test/clientWorkspace'
import { createClientIdentity, installClientIdentity } from '@client/connections'
import type { MobileClient } from './boot'
import { connectionOf, snapshotOf, type StateParts } from './state'
import { colorHex } from './theme'

it('keeps compatible shared releases usable, and blocks a sole client awaiting confirmation', () => {
  const state = { kind: 'connected', runtimeVersion: '2.0.3' } as const
  expect(connectionOf(state, '2.0.4')).toMatchObject({ usable: true, actions: [], updating: false })
  expect(connectionOf(state, '2.0.4', { running: false, required: { update: 'runtime', runtimeVersion: '2.0.3', appVersion: '2.0.4' } }))
    .toMatchObject({ usable: false, actions: ['updateRuntime'] })
})

it('blocks interaction while updating, reconnecting, or using an incompatible protocol', () => {
  expect(connectionOf({ kind: 'connected', runtimeVersion: '2.0.4' }, '2.0.4', { running: true, required: null })).toMatchObject({ usable: false, updating: true })
  expect(connectionOf({ kind: 'offline', lastSeen: 1, retrying: true }, '2.0.4').usable).toBe(false)
  expect(connectionOf({ kind: 'incompatible', runtimeVersion: '2.0.3' }, '2.0.4')).toMatchObject({ usable: false, actions: ['updateRuntime'] })
})

it('speaks of the computer, and says when Cate needs to run or be updated there', () => {
  const words = (...args: Parameters<typeof connectionOf>) => { const { title, text } = connectionOf(...args); return `${title}: ${text}` }
  expect(words({ kind: 'connecting' }, '2.0.4')).toBe('Connecting: Connecting to the computer.')
  expect(words({ kind: 'connecting' }, '2.0.4', undefined, true)).toBe('Connecting: Opening the workspace.')
  expect(words({ kind: 'stopped' }, '2.0.4')).toBe('Cate is not running: Start Cate on the computer, then try again.')
  expect(words({ kind: 'incompatible', runtimeVersion: '2.0.3' }, '2.0.4')).toMatch(/^Computer needs an update: .*all its workspaces\.$/)
  expect(words({ kind: 'incompatible', runtimeVersion: '2.0.5' }, '2.0.4')).toMatch(/^Update Cate: .*Update this app/)
})

it('carries every workspace, open or not, and each panel and worktree in the color the active theme gives it', () => {
  registerPanelDefinitions(PANEL_DEFINITIONS)
  installClientIdentity(createClientIdentity({ device: { name: 'phone', publicKey: 'K' }, features: [] }))
  const doc = buildDocument([
    { kind: 'setWorktree', worktree: { id: 'main', path: '/repo', color: 'green', status: 'ready' } },
    { kind: 'setWorktree', worktree: { id: 'feat', path: '/feat', color: 'blue', status: 'ready' } },
    add('t', { to: 'window', windowId: MAIN_WINDOW }, 'terminal', { worktreeId: 'feat' }),
  ])
  const ws = attachTestWorkspace('ws', doc)
  const entry = (id: string, name: string, open: boolean) => ({ id, machine: 'm', root: '/repo', name, open, lastOpenedAt: 0, work: [], devices: [] })
  const settings: Record<string, unknown> = { worktreeTint: true, linkOpenTarget: 'ask' }
  const machine = { key: 'm', getState: () => ({ kind: 'connected', runtimeVersion: '1' }) }
  const connection = { workspaceId: 'ws', machine, workspaceRoot: '/repo', getState: () => ({ kind: 'connected', runtimeVersion: '1' }) } as unknown as WorkspaceConnection
  const client = {
    version: '1',
    settings: { get: (key: string) => settings[key] },
    machines: {
      getSnapshot: () => ({ machines: [{ key: 'm', name: 'studio', state: machine.getState() }], entries: [entry('ws', 'Open', true), entry('old', 'Closed', false)] }),
    },
    connections: { machine: () => machine, get: (id: string) => (id === 'ws' ? connection : undefined) },
    runtimeUpdates: { run: () => null, required: () => null },
  } as unknown as MobileClient
  const theme = BUILT_IN_BY_ID[DEFAULT_DARK_THEME_ID]
  const parts = {
    agents: { agents: () => [] },
    relations: { enabled: () => false },
    computers: { facts: () => ({ power: null, push: null, whenClosed: null }) },
    links: { prompt: () => null },
    threads: { snapshot: () => ({ threads: [], unreportedAgents: null, search: { query: '', workspaceIds: [] } }) },
    appearance: { theme: () => theme },
  } as unknown as StateParts
  try {
    const state = snapshotOf(client, parts)
    const blue = colorHex(worktreeColor('blue', theme)!)
    expect(state.machines).toMatchObject([{ id: 'm', name: 'studio', connection: { kind: 'connected' } }])
    expect(state.workspaces.map((w) => [w.id, w.machine, w.open, w.connection.kind])).toEqual([['ws', 'm', true, 'connected'], ['old', 'm', false, 'closed']])
    expect(state.workspaces[0].worktrees.map((w) => [w.id, w.color])).toEqual([['main', colorHex(worktreeColor('green', theme)!)], ['feat', blue]])
    expect(state.workspaces[0].panels![0]).toMatchObject({ id: 't', worktreeId: 'feat', tint: blue })
    settings.worktreeTint = false
    expect(snapshotOf(client, parts).workspaces[0].panels![0].tint).toBeNull()
  } finally {
    ws.detach()
    installClientIdentity(null)
  }
})
