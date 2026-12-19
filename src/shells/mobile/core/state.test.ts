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
  expect(connectionOf(state, '2.0.4', false, false, { update: 'runtime', runtimeVersion: '2.0.3', appVersion: '2.0.4' }))
    .toMatchObject({ usable: false, actions: ['updateRuntime'] })
})

it('blocks interaction while updating, reconnecting, or using an incompatible protocol', () => {
  expect(connectionOf({ kind: 'connected', runtimeVersion: '2.0.4' }, '2.0.4', false, true)).toMatchObject({ usable: false, updating: true })
  expect(connectionOf({ kind: 'offline', lastSeen: 1, retrying: true }, '2.0.4').usable).toBe(false)
  expect(connectionOf({ kind: 'incompatible', runtimeVersion: '2.0.3' }, '2.0.4')).toMatchObject({ usable: false, actions: ['updateRuntime'] })
})

it('carries the closed workspaces, and each panel and worktree in the color the active theme gives it', () => {
  registerPanelDefinitions(PANEL_DEFINITIONS)
  installClientIdentity(createClientIdentity({ device: { name: 'phone', publicKey: 'K' }, features: [] }))
  const doc = buildDocument([
    { kind: 'setWorktree', worktree: { id: 'main', path: '/repo', color: 'green', status: 'ready' } },
    { kind: 'setWorktree', worktree: { id: 'feat', path: '/feat', color: 'blue', status: 'ready' } },
    add('t', { to: 'window', windowId: MAIN_WINDOW }, 'terminal', { worktreeId: 'feat' }),
  ])
  const ws = attachTestWorkspace('ws', doc)
  const paired = (id: string, name: string) => ({ id, kind: 'paired', runtimeId: id, name, endpoints: [], pairedAt: 0, lastOpenedAt: null })
  const settings: Record<string, unknown> = { worktreeTint: true, linkOpenTarget: 'ask' }
  const connection = { workspaceId: 'ws', workspaceRoot: '/repo', startsRuntime: false, getState: () => ({ kind: 'connected', runtimeVersion: '1' }) } as unknown as WorkspaceConnection
  const client = {
    version: '1',
    settings: { get: (key: string) => settings[key] },
    workspaces: {
      getSnapshot: () => ({ entries: [paired('ws', 'Open')], open: ['ws'] }),
      getRecentSnapshot: () => [paired('ws', 'Open'), paired('old', 'Closed')],
    },
    connections: { get: (id: string) => (id === 'ws' ? connection : undefined) },
    runtimeUpdates: { run: () => null, required: () => null },
  } as unknown as MobileClient
  const theme = BUILT_IN_BY_ID[DEFAULT_DARK_THEME_ID]
  const parts = {
    agents: { agents: () => [], power: () => null, push: () => null },
    relations: { enabled: () => false },
    availability: { whenClosed: () => null },
    links: { prompt: () => null },
    threads: { snapshot: () => ({ threads: [], unreportedAgents: null, search: { query: '', workspaceIds: [] } }) },
    appearance: { theme: () => theme },
  } as unknown as StateParts
  try {
    const state = snapshotOf(client, parts)
    const blue = colorHex(worktreeColor('blue', theme)!)
    expect(state.workspaces.map((w) => w.id)).toEqual(['ws'])
    expect(state.closed).toEqual([{ id: 'old', name: 'Closed' }])
    expect(state.workspaces[0].worktrees.map((w) => [w.id, w.color])).toEqual([['main', colorHex(worktreeColor('green', theme)!)], ['feat', blue]])
    expect(state.workspaces[0].panels![0]).toMatchObject({ id: 't', worktreeId: 'feat', tint: blue })
    settings.worktreeTint = false
    expect(snapshotOf(client, parts).workspaces[0].panels![0].tint).toBeNull()
  } finally {
    ws.detach()
    installClientIdentity(null)
  }
})
