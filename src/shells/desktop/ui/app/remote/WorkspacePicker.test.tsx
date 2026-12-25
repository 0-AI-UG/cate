import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { installClientApp, type ClientApp } from '../app'
import { installDesktopPort, type DesktopPort } from '../desktop'
import { openFolder, removeWorkspaces, selectWorkspace } from '../navigation'
import { INITIAL_UI_STATE, useUIStore } from '../state/uiStore'
import { installFakeApp, pairedComputer, thisComputer, workspaceEntry, type FakeAppOptions } from '../../../../../test/fakeClientApp'
import { OpenWorkspaceDialog } from './OpenWorkspaceDialog'
import { WorkspacePicker } from './WorkspacePicker'

vi.mock('../navigation', () => ({ selectWorkspace: vi.fn(), openFolder: vi.fn(async () => true), removeWorkspaces: vi.fn(async () => {}) }))

const pickFolder = vi.fn<() => Promise<string | null>>(async () => null)
const recent = workspaceEntry('paired:m/recent', { name: 'Recent', lastOpenedAt: 2 })
const older = workspaceEntry('this/older', { name: 'Older' })
const install = (options: FakeAppOptions = {}) => installFakeApp({
  machines: [thisComputer, pairedComputer('m', 'Studio')],
  entries: [recent, older],
  app: { pair: vi.fn() as unknown as ClientApp['pair'] },
  ...options,
})

let host: HTMLDivElement
let root: Root
beforeEach(() => {
  vi.clearAllMocks()
  installDesktopPort({ pickFolder } as unknown as DesktopPort)
  install()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
})
afterEach(() => {
  act(() => root.unmount())
  host.remove()
  installDesktopPort(null)
  installClientApp(null)
  useUIStore.setState(INITIAL_UI_STATE)
})

const rows = () => [...document.querySelectorAll<HTMLElement>('[role="option"]')]
const row = (label: string) => rows().find((r) => r.textContent?.startsWith(label))!

it('leads with recent workspaces, names their computer, and opens the picked one', async () => {
  const picked = vi.fn()
  await act(async () => root.render(<WorkspacePicker onPicked={picked} />))
  expect(rows()[0].textContent).toContain('RecentStudio')
  expect(rows()[1].textContent).toContain('Older')
  await act(async () => rows()[0].click())
  expect(selectWorkspace).toHaveBeenCalledWith('paired:m/recent')
  expect(picked).toHaveBeenCalledOnce()
})

it('with one computer, opens a folder with the native dialog and never names the computer', async () => {
  install({ machines: [thisComputer], entries: [older] })
  await act(async () => root.render(<WorkspacePicker />))
  expect(rows().map((r) => r.textContent)).toEqual([expect.stringMatching(/^Older$/), expect.stringContaining('Open Folder…'), expect.stringContaining('Connect to a Computer…')])
  pickFolder.mockResolvedValueOnce('/code/app')
  await act(async () => row('Open Folder…').click())
  expect(openFolder).toHaveBeenCalledExactlyOnceWith('this', '/code/app')
})

it('with several, chooses the computer first: this one keeps the native dialog, another shows its folders', async () => {
  await act(async () => root.render(<WorkspacePicker />))
  await act(async () => row('This computer…').click())
  expect(pickFolder).toHaveBeenCalledOnce()
  expect(useUIStore.getState().folderMachine).toBeNull()
  await act(async () => row('Studio…').click())
  expect(useUIStore.getState().folderMachine).toBe('paired:m')
})

it('goes on to connecting to a computer', async () => {
  await act(async () => root.render(<WorkspacePicker />))
  await act(async () => row('Connect to a Computer…').click())
  expect(useUIStore.getState().connectComputer).toEqual({})
})

it('takes the keys from the list and from a row that has focus, and numbers its rows with chips', async () => {
  await act(async () => root.render(<WorkspacePicker />))
  const list = host.querySelector('[role="listbox"]')!
  await act(async () => list.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })))
  expect(selectWorkspace).toHaveBeenCalledExactlyOnceWith('paired:m/recent')
  expect(rows().slice(0, 2).map((r) => r.dataset.key)).toEqual(['1', '2'])
  rows()[0].focus()
  await act(async () => rows()[0].dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true })))
  expect(rows()[1].getAttribute('aria-selected')).toBe('true')
  // The remove button keeps its own Enter.
  const remove = host.querySelector('[aria-label="Remove Recent"]')!
  await act(async () => remove.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })))
  expect(selectWorkspace).toHaveBeenCalledOnce()
})

it('removes a workspace with the button in its row, without opening it', async () => {
  await act(async () => root.render(<WorkspacePicker />))
  const remove = host.querySelector<HTMLButtonElement>('[aria-label="Remove Recent"]')!
  expect(remove.parentElement!.querySelector('[role="option"]')!.textContent).toContain('Recent')
  expect(remove.parentElement!.textContent).not.toContain('Recent workspaces')
  await act(async () => remove.click())
  expect(removeWorkspaces).toHaveBeenCalledExactlyOnceWith(['paired:m/recent'])
  expect(selectWorkspace).not.toHaveBeenCalled()
})

const dialog = () => document.querySelector('[role="dialog"]')

it('Open Workspace… shows the picker over the workspace the window shows', () => {
  useUIStore.setState({ selectedWorkspaceId: 'this/older', overlay: { view: 'settings' } })
  useUIStore.getState().openWorkspacePicker()
  expect(useUIStore.getState()).toMatchObject({ selectedWorkspaceId: 'this/older', openDialogOpen: true, overlay: null })
})

it('Open shows as a dialog, and Escape closes it', async () => {
  useUIStore.setState({ openDialogOpen: true })
  await act(async () => root.render(<OpenWorkspaceDialog />))
  expect(dialog()).toBeTruthy()
  await act(async () => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })) })
  expect(useUIStore.getState().openDialogOpen).toBe(false)
})

it('Open shows nothing of its own while the page shows the picker', async () => {
  useUIStore.setState({ openDialogOpen: true, pickerOnPage: true })
  await act(async () => root.render(<OpenWorkspaceDialog />))
  expect(dialog()).toBeNull()
})

it('the Open dialog stays when the native folder dialog is cancelled, and closes on a pick', async () => {
  install({ machines: [thisComputer] })
  useUIStore.setState({ openDialogOpen: true })
  await act(async () => root.render(<OpenWorkspaceDialog />))
  await act(async () => row('Open Folder…').click())
  expect(useUIStore.getState().openDialogOpen).toBe(true)
  pickFolder.mockResolvedValueOnce('/code/app')
  await act(async () => row('Open Folder…').click())
  expect(useUIStore.getState().openDialogOpen).toBe(false)
})

it('the Open dialog steps aside for the folders of a computer and comes back, and gives way to connecting to one', async () => {
  useUIStore.setState({ openDialogOpen: true })
  await act(async () => root.render(<OpenWorkspaceDialog />))
  await act(async () => row('Studio…').click())
  expect(dialog()).toBeNull()
  await act(async () => useUIStore.getState().openFolderDialog(null))
  expect(dialog()).not.toBeNull()
  await act(async () => row('Connect to a Computer…').click())
  expect(useUIStore.getState()).toMatchObject({ openDialogOpen: false, connectComputer: {} })
})
