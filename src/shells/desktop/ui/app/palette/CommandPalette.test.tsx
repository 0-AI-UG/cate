import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act } from 'react'
import type { WorkspaceList, WorkspaceListSnapshot } from '@client/workspaces'
import { installClientApp, type ClientApp } from '../app'
import { registerActions } from '@client/host'
import { INITIAL_UI_STATE, useUIStore } from '../state/uiStore'
import { CommandPalette } from './CommandPalette'
import { noRuntimeUpdates } from '@client/connections/testing'

let host: HTMLDivElement
let root: Root
const stops: (() => void)[] = []

function fakeWorkspaces(snapshot: WorkspaceListSnapshot): WorkspaceList {
  return { getSnapshot: () => snapshot, subscribe: () => () => {}, get: (id: string) => snapshot.entries.find((e) => e.id === id) } as unknown as WorkspaceList
}

function type(input: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
  act(() => {
    setter.call(input, value)
    input.dispatchEvent(new Event('input', { bubbles: true }))
  })
}

function key(input: HTMLInputElement, k: string): void {
  act(() => { input.dispatchEvent(new KeyboardEvent('keydown', { key: k, bubbles: true })) })
}

beforeEach(() => {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  installClientApp({
    runtimeUpdates: noRuntimeUpdates,
    workspaces: fakeWorkspaces({
      entries: [{ kind: 'local', id: 'local:/p/cate', root: '/p/cate', name: 'cate', lastOpenedAt: 1 }],
      open: [],
    }),
    connections: {} as ClientApp['connections'],
    version: '2.1.0',
  })
  useUIStore.setState({ ...INITIAL_UI_STATE, commandPaletteOpen: true })
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  for (const stop of stops.splice(0)) stop()
  installClientApp(null)
})

describe('CommandPalette', () => {
  it('renders nothing while closed', () => {
    useUIStore.setState({ commandPaletteOpen: false })
    act(() => root.render(<CommandPalette />))
    expect(document.body.querySelector('[aria-label="Command palette"]')).toBeNull()
  })

  it('lists bound actions and workspaces, but not unbound or unavailable actions', () => {
    stops.push(registerActions(
      { openSettings: { title: 'Settings…' }, toggleMinimap: { title: 'Toggle Minimap' } },
      { openSettings: { run: vi.fn() }, toggleMinimap: { run: vi.fn(), requires: ['canvas'] } },
    ))
    act(() => root.render(<CommandPalette />))
    const text = document.body.textContent ?? ''
    expect(text).toContain('Settings…')
    expect(text).toContain('cate')
    expect(text).not.toContain('Toggle Minimap')
  })

  it('filters by the query and runs the selected command on Enter, closing first', () => {
    const run = vi.fn(() => { expect(useUIStore.getState().commandPaletteOpen).toBe(false) })
    stops.push(registerActions(
      { openSettings: { title: 'Settings…' }, connect: { title: 'Panels: Connect focused panel…' } },
      { openSettings: { run: vi.fn() }, connect: { run } },
    ))
    act(() => root.render(<CommandPalette />))
    const input = document.body.querySelector('input') as HTMLInputElement
    type(input, 'connect')
    expect(document.body.textContent).not.toContain('Settings…')
    key(input, 'Enter')
    expect(run).toHaveBeenCalledTimes(1)
  })

  it('numbers the results while the list has focus; typing goes to the search, whose arrows hand focus back', () => {
    const runs: string[] = []
    stops.push(registerActions(
      { 'test.one': { title: 'Zebra one' }, 'test.two': { title: 'Zebra two' } },
      { 'test.one': { run: () => { runs.push('one') } }, 'test.two': { run: () => { runs.push('two') } } },
    ))
    act(() => root.render(<CommandPalette />))
    const input = document.body.querySelector('input') as HTMLInputElement
    const list = document.body.querySelector('[role="listbox"]') as HTMLElement
    expect(document.activeElement).toBe(list)
    // A key typed on the list moves focus to the search.
    key(list as HTMLInputElement, 'z')
    expect(document.activeElement).toBe(input)
    type(input, 'zebra')
    // In the search the digits are typed: no chips.
    expect(document.body.querySelector('[data-key]')).toBeNull()
    expect(document.body.textContent).not.toContain('Pick')
    key(input, 'ArrowUp')
    expect(document.activeElement).toBe(list)
    expect(document.body.textContent).toContain('1–2Pick')
    expect([...document.body.querySelectorAll('[data-key]')].map((row) => row.getAttribute('data-key'))).toEqual(['1', '2'])
    key(list as HTMLInputElement, 'Enter')
    expect(runs).toEqual(['two'])
  })

  it('picks a result by its digit', () => {
    const runs: string[] = []
    stops.push(registerActions(
      { 'test.one': { title: 'Zebra one' }, 'test.two': { title: 'Zebra two' } },
      { 'test.one': { run: () => { runs.push('one') } }, 'test.two': { run: () => { runs.push('two') } } },
    ))
    act(() => root.render(<CommandPalette />))
    type(document.body.querySelector('input') as HTMLInputElement, 'zebra')
    act(() => (document.body.querySelector('[role="listbox"]') as HTMLElement).focus())
    key(document.body.querySelector('[role="listbox"]') as HTMLInputElement, '1')
    expect(runs).toEqual(['one'])
  })

  it('closes on Escape', () => {
    act(() => root.render(<CommandPalette />))
    key(document.body.querySelector('input') as HTMLInputElement, 'Escape')
    expect(useUIStore.getState().commandPaletteOpen).toBe(false)
  })
})
