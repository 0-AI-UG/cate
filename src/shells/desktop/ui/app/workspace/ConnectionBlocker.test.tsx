import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act } from 'react'
import type { ConnectionState } from '@client/connections'
import { RECONNECT_GRACE_MS } from '@client/machines'
import { installClientApp, type ClientApp } from '../app'
import { installFakeApp, pairedComputer, thisComputer, workspaceEntry } from '../../../../../test/fakeClientApp'
import { INITIAL_UI_STATE, useUIStore } from '../state/uiStore'
import { installDesktopPort, type DesktopPort, type InstallProgressEvent } from '../desktop'
import { removeWorkspaces } from '../navigation'
import { DIALOG_TOP } from '../../kernel/interaction'
import { ConnectionBlocker } from './ConnectionBlocker'

vi.mock('../navigation', async (original) => ({ ...await original<object>(), removeWorkspaces: vi.fn() }))

let host: HTMLDivElement
let root: Root

function fakeConnection(state: ConnectionState) {
  const listeners = new Set<() => void>()
  const connection = {
    workspaceId: 'this/ws',
    startsRuntime: true,
    state,
    getState: () => connection.state,
    subscribe: (l: () => void) => { listeners.add(l); return () => { listeners.delete(l) } },
    retryNow: vi.fn(),
    key: 'this',
    // The machine shares the state of its workspace here.
    get machine() { return connection },
    set(next: ConnectionState) {
      connection.state = next
      for (const l of [...listeners]) l()
    },
  }
  return connection
}

let app: ReturnType<typeof installFakeApp>

function mount(connection: ReturnType<typeof fakeConnection>) {
  app = installFakeApp({
    entries: [workspaceEntry('this/ws'), workspaceEntry('this/running', { root: '/p' })],
    app: { version: '2.0.5', connections: { get: () => connection, subscribe: () => () => {} } as unknown as ClientApp['connections'] },
  })
  act(() => root.render(<ConnectionBlocker workspaceId="this/ws"><button>panel</button></ConnectionBlocker>))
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
    expect(cover()?.className).toContain(DIALOG_TOP)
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
    expect(cover()?.textContent).toContain('Update Cate on This computer')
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

  it('a folder inside a running workspace offers to close that one, or to open it instead', () => {
    const connection = fakeConnection({ kind: 'refused', message: '/p/app is inside the workspace /p, which is already running.', overlaps: { id: 'running', root: '/p', inside: true } })
    mount(connection)
    expect(cover()?.textContent).toContain('p is open')
    expect(cover()?.textContent).toContain('Only one of them can be open at a time.')
    const labels = [...cover()!.querySelectorAll('[data-menu-item]')].map((b) => b.textContent)
    expect(labels).toEqual(['Close p and open this', 'Open p', 'Remove Workspace…', 'Copy diagnostic', 'Show full text'])
    // The daemon's own sentence stays in the technical details (with Copy).
    expect(cover()?.textContent).toContain('Technical details')
    const buttons = [...cover()!.querySelectorAll('button')]
    expect(buttons.find((button) => button.textContent === 'Copy diagnostic')).toBeDefined()
    expect(cover()?.textContent).not.toContain('/p/app is inside the workspace /p')
    act(() => buttons.find((button) => button.textContent === 'Show full text')!.click())
    expect(cover()?.querySelector('pre')?.textContent).toContain('/p/app is inside the workspace /p')
  })

  it('Open shows the running workspace instead; Close closes it and opens this one', async () => {
    const connection = fakeConnection({ kind: 'refused', message: 'inside', overlaps: { id: 'running', root: '/p', inside: true } })
    connection.retryNow.mockImplementation(() => connection.set({ kind: 'connected' } as ConnectionState))
    mount(connection)
    const row = (label: string) => [...cover()!.querySelectorAll<HTMLElement>('[data-menu-item]')].find((item) => item.textContent === label)!
    await act(async () => row('Open p').click())
    expect(useUIStore.getState().selectedWorkspaceId).toBe('this/running')
    useUIStore.setState(INITIAL_UI_STATE)
    expect(app.machines.stop).not.toHaveBeenCalled()
    await act(async () => row('Close p and open this').click())
    expect(app.machines.stop).toHaveBeenCalledExactlyOnceWith('this/running')
    await act(() => vi.advanceTimersByTimeAsync(1_000))
    expect(cover()).toBeNull()
  })

  it('moves through its remedies with the arrows and picks one by its digit', async () => {
    const connection = fakeConnection({ kind: 'refused', message: '/p/app is inside the workspace /p, which is already running.', overlaps: { id: 'running', root: '/p', inside: true } })
    mount(connection)
    const list = cover()!.querySelector<HTMLElement>('[role="listbox"]')!
    const press = (key: string) => act(() => { list.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })) })
    const active = () => cover()!.querySelector('[data-list-row][aria-selected="true"]')?.textContent
    expect([...cover()!.querySelectorAll<HTMLElement>('[data-list-row]')].map((row) => row.dataset.key)).toEqual(['1', '2', '3', '4', '5'])
    expect(cover()!.textContent).toContain('1–5Pick')
    expect(active()).toBe('Close p and open this')
    press('ArrowUp')
    expect(active()).toBe('Show full text')
    press('Home')
    expect(active()).toBe('Close p and open this')
    press('3')
    await act(async () => {})
    expect(removeWorkspaces).toHaveBeenCalledWith(['this/ws'])
  })

  it('a folder containing a running workspace offers only to close it', () => {
    mount(fakeConnection({ kind: 'refused', message: 'contains', overlaps: { id: 'running', root: '/p/app', inside: false } }))
    const labels = [...cover()!.querySelectorAll('[data-menu-item]')].map((b) => b.textContent)
    expect(labels).toEqual(['Close app and open this', 'Remove Workspace…', 'Copy diagnostic', 'Show full text'])
  })

  it('a folder that is gone offers to remove it', async () => {
    mount(fakeConnection({ kind: 'refused', message: 'The folder /p/app does not exist.' }))
    expect(cover()?.textContent).toContain('Folder not found')
    act(() => (cover()!.querySelector('[data-menu-item]') as HTMLButtonElement).click())
    await act(async () => {})
    expect(removeWorkspaces).toHaveBeenCalledWith(['this/ws'])
  })

  it('covers a lost connection only after a grace, and uncovers when it is back', () => {
    const connection = fakeConnection({ kind: 'connected' })
    mount(connection)
    act(() => connection.set({ kind: 'offline', lastSeen: null, retrying: false, error: 'connect ECONNREFUSED' }))
    expect(cover()).toBeNull()
    act(() => { vi.advanceTimersByTime(400) })
    // It never connected: not available, the full card says why.
    expect(cover()?.textContent).toContain('Cate did not start.')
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
    installFakeApp({
      machines: [thisComputer, { ...pairedComputer('m', 'box'), key: 'ssh:ssh box', kind: 'ssh' }],
      entries: [workspaceEntry('ssh:ssh box/site')],
      app: { connections: { get: () => connection, subscribe: () => () => {} } as unknown as ClientApp['connections'] },
    })
    act(() => root.render(<ConnectionBlocker workspaceId="ssh:ssh box/site"><button>panel</button></ConnectionBlocker>))
    act(() => { vi.advanceTimersByTime(500) })
    act(() => send({ target: 'ssh:ssh box', progress: { phase: 'upload', received: 12_000_000, total: 48_000_000 } }))
    expect(cover()?.textContent).toContain('Sending Cate to box')
    expect(cover()?.textContent).toContain('12.0 of 48.0 MB')
    expect(cover()?.querySelector('[role="progressbar"]')?.getAttribute('aria-valuenow')).toBe('25')
    act(() => send({ target: 'ssh:ssh box', progress: null }))
    expect(cover()?.querySelector('[role="progressbar"]')).toBeNull()
    installDesktopPort(null)
  })
})
