import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act } from 'react'
import type { ConnectionState, WorkspaceConnection } from '@client/connections'
import type { WorkspaceEntry } from '@client/workspaces'
import { WorkspaceProgress, unavailableReason } from './connectionStatus'

vi.mock('../navigation', () => ({ selectWorkspace: vi.fn(async () => {}), openLocalFolder: vi.fn(async () => {}) }))

let host: HTMLDivElement
let root: Root

function fakeConnection(state: ConnectionState) {
  return {
    workspaceId: 'ws-1',
    startsRuntime: false,
    state,
    getState: () => state,
    subscribe: () => () => {},
    retryNow: vi.fn(),
  }
}

const render = (connection: ReturnType<typeof fakeConnection> | undefined) => {
  act(() => root.render(
    <WorkspaceProgress connection={connection as unknown as WorkspaceConnection} />,
  ))
  return host.querySelector<HTMLElement>('[data-connection-status]')
}

beforeEach(() => {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
})

describe('WorkspaceProgress', () => {
  it('shows nothing while connected', () => {
    expect(render(fakeConnection({ kind: 'connected' }))).toBeNull()
  })

  it('is a spinner while connecting or reconnecting, never a dot', () => {
    expect(render(fakeConnection({ kind: 'connecting' }))?.querySelector('[role="status"]')?.getAttribute('aria-label')).toBe('Connecting')
    const reconnecting = render(fakeConnection({ kind: 'offline', lastSeen: Date.now() - 1000, retrying: true }))
    expect(reconnecting?.querySelector('[role="status"]')?.getAttribute('aria-label')).toBe('Reconnecting')
    expect(host.querySelector('.rounded-full')).toBeNull()
  })

  it('shows nothing once the workspace is not available (its reason is in its row)', () => {
    expect(render(fakeConnection({ kind: 'offline', lastSeen: null, retrying: true }))).toBeNull()
  })
})

describe('unavailableReason', () => {
  const local = { kind: 'local', id: 'local:/p', root: '/p', name: 'p', lastOpenedAt: null } as unknown as WorkspaceEntry
  const paired = { kind: 'paired', id: 'paired:r', runtimeId: 'r', name: 'r' } as unknown as WorkspaceEntry

  it('says whether a local workspace without a connection runs', () => {
    expect(unavailableReason(local, undefined, false)).toBe('Stopped')
    expect(unavailableReason(local, undefined, true)).toBe('Running, not open')
    expect(unavailableReason(paired, undefined, false)).toBe('Not connected')
  })

  it('uses the status title of a connection', () => {
    const connection = fakeConnection({ kind: 'offline', lastSeen: null, retrying: true, error: 'ECONNREFUSED' }) as unknown as WorkspaceConnection
    expect(unavailableReason(paired, connection, false)).toBe('Not reachable')
  })
})
