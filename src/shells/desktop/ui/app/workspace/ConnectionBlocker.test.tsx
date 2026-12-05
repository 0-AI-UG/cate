import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act } from 'react'
import type { ConnectionState } from '@client/connections'
import type { WorkspaceList } from '@client/workspaces'
import { installClientApp, type ClientApp } from '../app'
import { installDesktopPort, type DesktopPort, type InstallProgressEvent } from '../desktop'
import { ConnectionBlocker } from './ConnectionBlocker'
import { noRuntimeUpdates } from '@client/connections/testing'

let host: HTMLDivElement
let root: Root

function fakeConnection(state: ConnectionState) {
  const listeners = new Set<() => void>()
  const connection = {
    workspaceId: 'ws',
    startsRuntime: true,
    state,
    getState: () => connection.state,
    subscribe: (l: () => void) => { listeners.add(l); return () => { listeners.delete(l) } },
    retryNow: vi.fn(),
    runtime: { runtime: { update: vi.fn(async () => { throw new Error('in use') }), info: vi.fn() } },
    set(next: ConnectionState) {
      connection.state = next
      for (const l of [...listeners]) l()
    },
  }
  return connection
}

const close = vi.fn(async () => {})
const getSnapshot = () => ({ entries: [], open: [] })

function mount(connection: ReturnType<typeof fakeConnection>) {
  installClientApp({
    runtimeUpdates: noRuntimeUpdates,
    workspaces: { get: () => ({ kind: 'local', id: 'ws', name: 'ws' }), close, getSnapshot } as unknown as WorkspaceList,
    connections: { get: () => connection, subscribe: () => () => {} } as unknown as ClientApp['connections'],
    version: '2.0.5',
  })
  act(() => root.render(<ConnectionBlocker workspaceId="ws"><button>panel</button></ConnectionBlocker>))
}

const cover = () => host.querySelector('[data-connection-blocker]')
const content = () => [...host.querySelectorAll('button')].find((button) => button.textContent === 'panel')?.parentElement as HTMLElement

beforeEach(() => {
  vi.useFakeTimers()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  installClientApp(null)
  vi.useRealTimers()
})

describe('ConnectionBlocker', () => {
  it('leaves a connected workspace alone', () => {
    mount(fakeConnection({ kind: 'connected' }))
    expect(cover()).toBeNull()
    expect(content().hasAttribute('inert')).toBe(false)
  })

  it('keeps the canvas visible and inert during reconnection', () => {
    const connection = fakeConnection({ kind: 'connected' })
    mount(connection)
    expect(host.querySelector('header')).toBeNull()
    act(() => connection.set({ kind: 'offline', lastSeen: null, retrying: true }))
    expect(content().hasAttribute('inert')).toBe(true)
    act(() => { vi.advanceTimersByTime(400) })
    expect(cover()?.className).toContain('bg-transparent')
    expect(cover()?.querySelector('details summary')?.textContent).toBe('Technical details')
  })

  it('covers an incompatible workspace at once with the way to resolve it, and makes it inert', async () => {
    mount(fakeConnection({ kind: 'incompatible', runtimeVersion: '1.9.0' }))
    await act(async () => { await Promise.resolve() })
    expect(cover()?.textContent).toContain('Workspace update ready')
    expect(cover()?.textContent).toContain('Update and Stop Work')
    expect(content().hasAttribute('inert')).toBe(true)
  })

  it('a stopped runtime covers at once and offers to start again', () => {
    const connection = fakeConnection({ kind: 'stopped' })
    mount(connection)
    expect(cover()?.textContent).toContain('Workspace stopped')
    act(() => (cover()!.querySelector('button') as HTMLButtonElement).click())
    expect(connection.retryNow).toHaveBeenCalled()
  })

  it('a folder inside a running workspace offers to stop that one, or to open it instead', () => {
    const connection = fakeConnection({ kind: 'refused', message: '/p/app is inside the workspace /p, which is already running.', overlaps: { root: '/p', inside: true } })
    mount(connection)
    expect(cover()?.textContent).toContain('p is still running')
    expect(cover()?.textContent).toContain('This opens by itself once p stops.')
    const labels = [...cover()!.querySelectorAll('button')].map((b) => b.textContent)
    // The daemon's own sentence stays in the technical details (with Copy).
    expect(labels).toEqual(['Stop p', 'Open p', 'Close Workspace', 'Copy'])
  })

  it('a folder containing a running workspace offers only to stop it', () => {
    mount(fakeConnection({ kind: 'refused', message: 'contains', overlaps: { root: '/p/app', inside: false } }))
    const labels = [...cover()!.querySelectorAll('button')].map((b) => b.textContent)
    expect(labels).toEqual(['Stop app', 'Close Workspace', 'Copy'])
  })

  it('a folder that is gone offers to close it', async () => {
    mount(fakeConnection({ kind: 'offline', lastSeen: null, retrying: true, error: "ENOENT: no such file or directory, realpath '/p/app'" }))
    act(() => { vi.advanceTimersByTime(400) })
    expect(cover()?.textContent).toContain('Folder not found')
    act(() => (cover()!.querySelector('button') as HTMLButtonElement).click())
    await act(async () => {})
    expect(close).toHaveBeenCalledWith('ws')
  })

  it('covers a lost connection only after a grace, and uncovers when it is back', () => {
    const connection = fakeConnection({ kind: 'connected' })
    mount(connection)
    act(() => connection.set({ kind: 'offline', lastSeen: null, retrying: false, error: 'connect ECONNREFUSED' }))
    expect(cover()).toBeNull()
    act(() => { vi.advanceTimersByTime(400) })
    expect(cover()?.textContent).toContain('The runtime did not start.')
    expect(cover()?.textContent).not.toContain('ECONNREFUSED')
    act(() => (cover()?.querySelector('button') as HTMLButtonElement).click())
    expect(connection.retryNow).toHaveBeenCalled()
    act(() => connection.set({ kind: 'connected' }))
    expect(cover()).toBeNull()
    expect(content().hasAttribute('inert')).toBe(false)
  })

  it('while connecting waits for an install on the machine, shows how far it is', async () => {
    let send: (event: InstallProgressEvent) => void = () => {}
    installDesktopPort({
      installs: async () => [],
      onInstallProgress: (listener: (event: InstallProgressEvent) => void) => { send = listener; return () => {} },
    } as unknown as DesktopPort)
    const connection = fakeConnection({ kind: 'connecting' } as ConnectionState)
    installClientApp({
      runtimeUpdates: noRuntimeUpdates,
      workspaces: { get: () => ({ kind: 'machine', name: 'site', machine: { kind: 'ssh', target: { destination: 'box' } }, root: '/srv/site' }), close, getSnapshot } as unknown as WorkspaceList,
      connections: { get: () => connection, subscribe: () => () => {} } as unknown as ClientApp['connections'],
      version: '2.0.5',
    })
    act(() => root.render(<ConnectionBlocker workspaceId="ws"><button>panel</button></ConnectionBlocker>))
    act(() => { vi.advanceTimersByTime(500) })
    act(() => send({ target: 'ssh:ssh box', progress: { phase: 'upload', received: 12_000_000, total: 48_000_000 } }))
    expect(cover()?.textContent).toContain('Sending the Cate runtime to box')
    expect(cover()?.textContent).toContain('12.0 of 48.0 MB')
    expect(cover()?.querySelector('[role="progressbar"]')?.getAttribute('aria-valuenow')).toBe('25')
    act(() => send({ target: 'ssh:ssh box', progress: null }))
    expect(cover()?.querySelector('[role="progressbar"]')).toBeNull()
    installDesktopPort(null)
  })
})
