import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act } from 'react'
import type { ConnectionState } from '@client/connections'
import { RECONNECT_GRACE_MS, type WorkspaceList } from '@client/workspaces'
import { installClientApp, type ClientApp } from '../app'
import { INITIAL_UI_STATE, useUIStore } from '../state/uiStore'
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

function mount(connection: ReturnType<typeof fakeConnection>, extra: { workspaces?: object; connections?: object } = {}) {
  installClientApp({
    runtimeUpdates: noRuntimeUpdates,
    workspaces: { get: () => ({ kind: 'local', id: 'ws', name: 'ws' }), close, getSnapshot, ...extra.workspaces } as unknown as WorkspaceList,
    connections: { get: () => connection, subscribe: () => () => {}, ...extra.connections } as unknown as ClientApp['connections'],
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
    act(() => connection.set({ kind: 'offline', lastSeen: Date.now(), retrying: true }))
    expect(content().hasAttribute('inert')).toBe(true)
    act(() => { vi.advanceTimersByTime(400) })
    expect(cover()?.className).toContain('bg-transparent')
    // One quiet line: reconnecting, and since when.
    expect(cover()?.textContent).toContain('Reconnecting')
    expect(cover()?.querySelector('[data-status-message]')?.textContent).toContain('Last connected just now.')
  })

  it('a dropped connection that stays down past the grace gets the full card', () => {
    const connection = fakeConnection({ kind: 'connected' })
    mount(connection)
    act(() => connection.set({ kind: 'offline', lastSeen: Date.now(), retrying: true }))
    act(() => { vi.advanceTimersByTime(RECONNECT_GRACE_MS + 100) })
    expect(cover()?.className).not.toContain('bg-transparent')
    expect(cover()?.textContent).toContain('Offline')
    expect(cover()?.textContent).not.toContain('Reconnecting')
  })

  it('covers an incompatible workspace at once with the way to resolve it, and makes it inert', async () => {
    mount(fakeConnection({ kind: 'incompatible', runtimeVersion: '1.9.0' }))
    await act(async () => { await Promise.resolve() })
    expect(cover()?.textContent).toContain('Update workspace runtime')
    expect(cover()?.textContent).toContain('Update and restart')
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
    expect(cover()?.textContent).toContain('It opens when p stops.')
    const labels = [...cover()!.querySelectorAll('[data-menu-item]')].map((b) => b.textContent)
    expect(labels).toEqual(['Stop p', 'Open p', 'Close Workspace'])
    // The daemon's own sentence stays in the technical details (with Copy).
    expect(cover()?.textContent).toContain('Technical details')
    const buttons = [...cover()!.querySelectorAll('button')]
    expect(buttons.find((button) => button.textContent === 'Copy diagnostic')).toBeDefined()
    expect(cover()?.textContent).not.toContain('/p/app is inside the workspace /p')
    act(() => buttons.find((button) => button.textContent === 'Show full text')!.click())
    expect(cover()?.querySelector('pre')?.textContent).toContain('/p/app is inside the workspace /p')
  })

  it('Open shows the running workspace instead; Stop stops it and opens this one', async () => {
    const connection = Object.assign(
      fakeConnection({ kind: 'refused', message: 'inside', overlaps: { root: '/p', inside: true } }),
      { target: { kind: 'local', root: '/p/app' } },
    )
    const addBeside = vi.fn(async () => ({ id: 'running' }))
    const listeners = new Set<() => void>()
    const other = {
      state: { kind: 'connected' },
      subscribe: (l: () => void) => { listeners.add(l); return () => { listeners.delete(l) } },
      runtime: { runtime: {
        whenLeft: async () => ({ stops: true, otherDevices: [], work: [] }),
        stop: vi.fn(async () => { other.state = { kind: 'stopped' }; for (const l of [...listeners]) l() }),
      } },
    }
    const reach = vi.fn(async (_target: unknown, use: (c: unknown) => Promise<unknown>) => use(other))
    connection.retryNow.mockImplementation(() => connection.set({ kind: 'connected' } as ConnectionState))
    mount(connection, { workspaces: { addBeside }, connections: { reach } })
    const row = (label: string) => [...cover()!.querySelectorAll<HTMLElement>('[data-menu-item]')].find((item) => item.textContent === label)!
    await act(async () => row('Open p').click())
    expect(addBeside).toHaveBeenCalledExactlyOnceWith('ws', '/p')
    expect(useUIStore.getState().selectedWorkspaceId).toBe('running')
    useUIStore.setState(INITIAL_UI_STATE)
    expect(other.runtime.runtime.stop).not.toHaveBeenCalled()
    await act(async () => row('Stop p').click())
    expect(reach).toHaveBeenCalledWith({ kind: 'local', root: '/p' }, expect.any(Function))
    expect(other.runtime.runtime.stop).toHaveBeenCalledOnce()
    await act(() => vi.advanceTimersByTimeAsync(1_000))
    expect(cover()).toBeNull()
  })

  it('moves through its remedies with the arrows and picks one by its digit', async () => {
    const connection = fakeConnection({ kind: 'refused', message: '/p/app is inside the workspace /p, which is already running.', overlaps: { root: '/p', inside: true } })
    mount(connection)
    const list = cover()!.querySelector<HTMLElement>('[role="listbox"]')!
    const press = (key: string) => act(() => { list.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })) })
    const active = () => cover()!.querySelector('[data-list-row][aria-selected="true"]')?.textContent
    expect([...cover()!.querySelectorAll<HTMLElement>('[data-list-row]')].map((row) => row.dataset.key)).toEqual(['1', '2', '3'])
    expect(cover()!.textContent).toContain('1–3Pick')
    expect(active()).toBe('Stop p')
    press('ArrowUp')
    expect(active()).toBe('Close Workspace')
    press('Home')
    expect(active()).toBe('Stop p')
    press('3')
    await act(async () => {})
    expect(close).toHaveBeenCalledWith('ws')
  })

  it('a folder containing a running workspace offers only to stop it', () => {
    mount(fakeConnection({ kind: 'refused', message: 'contains', overlaps: { root: '/p/app', inside: false } }))
    const labels = [...cover()!.querySelectorAll('[data-menu-item]')].map((b) => b.textContent)
    expect(labels).toEqual(['Stop app', 'Close Workspace'])
  })

  it('a folder that is gone offers to close it', async () => {
    mount(fakeConnection({ kind: 'offline', lastSeen: null, retrying: true, error: "ENOENT: no such file or directory, realpath '/p/app'" }))
    act(() => { vi.advanceTimersByTime(400) })
    expect(cover()?.textContent).toContain('Folder not found')
    act(() => (cover()!.querySelector('[data-menu-item]') as HTMLButtonElement).click())
    await act(async () => {})
    expect(close).toHaveBeenCalledWith('ws')
  })

  it('covers a lost connection only after a grace, and uncovers when it is back', () => {
    const connection = fakeConnection({ kind: 'connected' })
    mount(connection)
    act(() => connection.set({ kind: 'offline', lastSeen: null, retrying: false, error: 'connect ECONNREFUSED' }))
    expect(cover()).toBeNull()
    act(() => { vi.advanceTimersByTime(400) })
    // It never connected: not available, the full card says why.
    expect(cover()?.textContent).toContain('The runtime did not start.')
    expect(cover()?.textContent).not.toContain('ECONNREFUSED')
    act(() => (cover()?.querySelector('[data-menu-item]') as HTMLButtonElement).click())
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
