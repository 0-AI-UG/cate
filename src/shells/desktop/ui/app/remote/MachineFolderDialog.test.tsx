import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act } from 'react'
import type { ConnectionState } from '@client/connections'
import { RpcError } from '@kernel/rpc/contract'
import type { ClientMachine } from '@client/machines'
import { showMessage } from '../../kernel/interaction'
import { installClientApp } from '../app'
import { INITIAL_UI_STATE, useUIStore } from '../state/uiStore'
import { installFakeApp, pairedComputer, thisComputer, workspaceEntry } from '../../../../../test/fakeClientApp'
import { MachineFolderDialog } from './MachineFolderDialog'

// A Mac keyboard: `command` keys are Cmd.
Object.defineProperty(navigator, 'platform', { value: 'MacIntel', configurable: true })

vi.mock('../../kernel/interaction', async (original) => ({ ...await original<object>(), showMessage: vi.fn(async () => 2) }))
vi.mock('../navigation', async (original) => ({ ...await original<object>(), selectWorkspace: vi.fn(async () => true) }))

const KEY = 'paired:m'
let host: HTMLDivElement
let root: Root

const listFolders = vi.fn(async ({ path }: { path: string }) => {
  if (path === '/gone') throw new Error('/gone is not a folder')
  return { path: path || '/home/u', dirs: ['app', 'site'] }
})
const createFolder = vi.fn(async ({ path }: { path: string }) => ({ path }))

async function show({ machine = pairedComputer('m', 'Studio'), last }: { machine?: ClientMachine; last?: string } = {}) {
  const app = installFakeApp({
    machines: [thisComputer, machine],
    entries: last ? [workspaceEntry(`${machine.key}/last`, { root: last })] : [],
    api: { [machine.key]: { workspaces: { listFolders, createFolder } } },
  })
  useUIStore.getState().openFolderDialog(machine.key)
  await act(async () => root.render(<MachineFolderDialog />))
  return app
}

const option = (label: string) => [...document.querySelectorAll<HTMLElement>('[role="option"]')].find((o) => o.textContent?.startsWith(label))!
const press = (key: string, init: KeyboardEventInit = {}) => act(async () => {
  document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }))
})
const type = (input: HTMLInputElement, value: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value)
  input.dispatchEvent(new Event('input', { bubbles: true }))
})

beforeEach(() => {
  listFolders.mockClear()
  createFolder.mockClear()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  installClientApp(null)
  useUIStore.setState(INITIAL_UI_STATE)
})

for (const machine of [pairedComputer('m', 'Studio'), { ...thisComputer, key: 'ssh:u@box', kind: 'ssh' as const, name: 'u@box' }]) {
  it(`picks a folder of a ${machine.kind} machine and opens it as a workspace`, async () => {
    const app = await show({ machine })
    expect(document.querySelector('[role="dialog"]')!.getAttribute('aria-label')).toBe(`Open a folder on ${machine.name}`)
    expect(listFolders).toHaveBeenLastCalledWith({ path: '' })
    // A folder row goes into the folder; the first row opens the folder shown.
    await act(async () => option('app').click())
    expect(listFolders).toHaveBeenLastCalledWith({ path: '/home/u/app' })
    expect([...document.querySelectorAll('nav[aria-label="Folder"] button')].map((b) => b.textContent)).toEqual(['/', 'home', 'u', 'app'])
    useUIStore.setState({ openDialogOpen: true })
    await act(async () => option('Open this folder').click())
    expect(app.machines.addFolder).toHaveBeenCalledExactlyOnceWith(machine.key, '/home/u/app')
    // The dialog and the picker behind it are gone.
    expect(useUIStore.getState()).toMatchObject({ folderMachine: null, openDialogOpen: false })
  })
}

it('shows the folders only once the machine answers', async () => {
  const states: [ConnectionState, string][] = [
    [{ kind: 'connecting' }, 'Connecting to Studio'],
    [{ kind: 'offline', lastSeen: null, retrying: false, error: 'ECONNREFUSED' }, 'Could not connect to Studio'],
  ]
  const app = await show({ machine: pairedComputer('m', 'Studio', states[0][0]) })
  expect(app.machines.connect).toHaveBeenCalledWith(KEY)
  for (const [state, text] of states) {
    await act(async () => app.set({ machines: [thisComputer, pairedComputer('m', 'Studio', state)] }))
    expect(document.body.textContent).toContain(text)
    expect(document.querySelector('[aria-label="Folders"]')).toBeNull()
  }
  await act(async () => option('Try again').click())
  expect(app.connections.machine(KEY)!.retryNow).toHaveBeenCalledOnce()
  await act(async () => app.set({ machines: [thisComputer, pairedComputer('m', 'Studio')] }))
  expect(option('Open this folder').textContent).toContain('/home/u')
})

it('browses with the keys: Backspace goes up, → goes in, ⌘L asks for a path; the folder opened last is marked', async () => {
  await show({ last: '/home/u/app' })
  expect(document.activeElement).toBe(document.querySelector('[role="listbox"][aria-label="Folders"]'))
  // Row 1 opens the folder shown, so Enter on arrival would open it.
  expect(option('Open this folder').getAttribute('aria-selected')).toBe('true')
  expect(option('Open this folder').textContent).toContain('/home/u/app')
  await press('Backspace')
  expect(listFolders).toHaveBeenLastCalledWith({ path: '/home/u' })
  expect(option('app').textContent).toBe('appopened last')
  // Digits pick the enabled rows: open here, app, site, new folder, go to a path.
  expect(document.body.textContent).toContain('1–5Pick')
  expect(document.body.textContent).toContain('EscClose')
  await press('ArrowDown')
  await press('ArrowRight')
  expect(listFolders).toHaveBeenLastCalledWith({ path: '/home/u/app' })
  await press('l', { metaKey: true })
  expect((document.querySelector('input[aria-label="Folder path"]') as HTMLInputElement).value).toBe('/home/u/app')
  // The path field takes the digits and Escape leaves it first.
  expect(document.body.textContent).not.toContain('Pick')
  expect(document.body.textContent).toContain('EscBack')
})

it('falls back to the home folder when the last one is gone, and opens a typed path', async () => {
  const app = await show({ last: '/gone' })
  expect(option('Open this folder').textContent).toContain('/home/u')
  await act(async () => option('Go to a path…').click())
  const path = document.querySelector('input[aria-label="Folder path"]') as HTMLInputElement
  expect(path.value).toBe('/home/u')
  await type(path, '/srv/site')
  await act(async () => path.form!.requestSubmit())
  await act(async () => option('Open this folder').click())
  expect(app.machines.addFolder).toHaveBeenCalledWith(KEY, '/srv/site')
})

it('makes a new folder and goes into it', async () => {
  await show()
  await act(async () => option('New folder').click())
  const name = document.querySelector('form input') as HTMLInputElement
  await type(name, 'fresh')
  await act(async () => name.form!.requestSubmit())
  expect(createFolder).toHaveBeenCalledExactlyOnceWith({ path: '/home/u/fresh' })
  expect(option('Open this folder').textContent).toContain('/home/u/fresh')
})

it('stays open when the person keeps the open workspace a folder overlaps', async () => {
  const app = await show()
  app.machines.addFolder.mockRejectedValueOnce(new RpcError('rejected', 'nested', { nested: { id: 'u', root: '/home', inside: true } }))
  await act(async () => option('Open this folder').click())
  expect(showMessage).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ buttons: ['Close home and Open This', 'Open home', 'Cancel'] }))
  expect(useUIStore.getState().folderMachine).toBe(KEY)
  expect(option('Open this folder')).toBeDefined()
  expect(document.querySelector('[role="alert"]')).toBeNull()
})
