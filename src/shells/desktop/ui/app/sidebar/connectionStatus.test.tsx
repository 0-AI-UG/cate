import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act } from 'react'
import type { ConnectionState, WorkspaceConnection } from '@client/connections'
import { WorkspaceStatus } from './connectionStatus'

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
    <WorkspaceStatus connection={connection as unknown as WorkspaceConnection} />,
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

describe('WorkspaceStatus', () => {
  it('shows nothing while connected or without a connection', () => {
    expect(render(fakeConnection({ kind: 'connected' }))).toBeNull()
    expect(render(undefined)).toBeNull()
  })

  it('is a spinner while connecting or reconnecting, never a dot', () => {
    expect(render(fakeConnection({ kind: 'connecting' }))?.querySelector('[role="status"]')?.getAttribute('aria-label')).toBe('Connecting')
    const reconnecting = render(fakeConnection({ kind: 'offline', lastSeen: Date.now() - 1000, retrying: true }))
    expect(reconnecting?.querySelector('[role="status"]')?.getAttribute('aria-label')).toBe('Reconnecting')
    expect(host.querySelector('.rounded-full')).toBeNull()
  })

  it('is a warning triangle named by the status title, without its message', () => {
    const el = render(fakeConnection({ kind: 'offline', lastSeen: null, retrying: true, error: 'ECONNREFUSED' }))
    expect(el?.getAttribute('aria-label')).toBe('Not reachable')
    expect(el?.querySelector('svg')).not.toBeNull()
    expect(el?.textContent).toBe('')
  })
})
