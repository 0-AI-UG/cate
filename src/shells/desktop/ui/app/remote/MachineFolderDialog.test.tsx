import { expect, it, vi } from 'vitest'
import { createRoot } from 'react-dom/client'
import { act, StrictMode } from 'react'
import type { MachineSetup } from '@runtime/daemon/contract'
import { MachineFolderDialog } from './MachineFolderDialog'

// A Mac keyboard: `command` keys are Cmd.
Object.defineProperty(navigator, 'platform', { value: 'MacIntel', configurable: true })

vi.mock('../navigation', () => ({ selectWorkspace: vi.fn(async () => true) }))

it('reaches the folder list under StrictMode, whose first check is cancelled', async () => {
  const aborts: Array<() => void> = []
  const setup = {
    // Like the real one: a cancel rejects what is running.
    ensureRuntime: vi.fn(() => new Promise((resolve, reject) => {
      aborts.push(() => reject(new Error('Cancelled.')))
      setTimeout(() => resolve({ home: '/home/u', installedNow: false }), 10)
    })),
    listDir: vi.fn(async (_m, path: string) => ({ path: path || '/home/u', dirs: ['app'] })),
    mkdir: vi.fn(),
    wslDistros: vi.fn(async () => []),
    cancel: vi.fn(async () => { aborts.shift()?.() }),
  } as unknown as MachineSetup
  const host = document.createElement('div')
  document.body.appendChild(host)
  const root = createRoot(host)
  await act(async () => root.render(
    <StrictMode>
      <MachineFolderDialog machine={{ kind: 'wsl', distro: 'Arch' }} setup={setup} onClose={() => {}} />
    </StrictMode>,
  ))
  await act(async () => { await new Promise((r) => setTimeout(r, 100)) })
  expect(document.body.textContent).toContain('app')
  expect(document.body.textContent).not.toContain('Cancelled')
  // The first check was cancelled and a second one ran.
  expect(setup.cancel).toHaveBeenCalledTimes(1)
  expect(setup.ensureRuntime).toHaveBeenCalledTimes(2)
  act(() => root.unmount())
  // Closing stops what still runs on the machine.
  expect(setup.cancel).toHaveBeenCalledTimes(2)
  host.remove()
})

it('shows the setup on its own, without the folder browser, until the runtime is there', async () => {
  let fail: (err: Error) => void = () => {}
  const setup = {
    ensureRuntime: vi.fn(() => new Promise((_resolve, reject) => { fail = reject })),
    listDir: vi.fn(),
    mkdir: vi.fn(),
    wslDistros: vi.fn(async () => []),
    cancel: vi.fn(async () => {}),
  } as unknown as MachineSetup
  const host = document.createElement('div')
  document.body.appendChild(host)
  const root = createRoot(host)
  await act(async () => root.render(<MachineFolderDialog machine={{ kind: 'wsl', distro: 'Arch' }} setup={setup} onClose={() => {}} />))
  expect(document.body.textContent).toContain('Connecting to WSL: Arch')
  expect(document.querySelector('[aria-label="Folders"]')).toBeNull()
  expect(document.querySelector('[aria-label="Folder path"]')).toBeNull()
  await act(async () => { fail(new Error('Permission denied.')) })
  expect(document.body.textContent).toContain('Could not set up WSL: Arch')
  expect(document.body.textContent).toContain('Permission denied.')
  expect([...document.querySelectorAll('button')].some((b) => b.textContent === 'Try again')).toBe(true)
  act(() => root.unmount())
  host.remove()
})

it('browses with the keys: Backspace goes up, → goes in, ⌘L asks for a path; the folder opened last is marked', async () => {
  const setup = {
    ensureRuntime: vi.fn(async () => ({ home: '/home/u', installedNow: false })),
    listDir: vi.fn(async (_m, path: string) => ({ path: path || '/home/u', dirs: ['app', 'site'] })),
    mkdir: vi.fn(),
    wslDistros: vi.fn(async () => []),
    cancel: vi.fn(async () => {}),
  } as unknown as MachineSetup
  const host = document.createElement('div')
  document.body.appendChild(host)
  const root = createRoot(host)
  await act(async () => root.render(<MachineFolderDialog machine={{ kind: 'wsl', distro: 'Arch' }} setup={setup} lastPath="/home/u/app" onClose={() => {}} />))
  await act(async () => { await new Promise((r) => setTimeout(r, 0)) })
  const list = document.querySelector('[role="listbox"][aria-label="Folders"]') as HTMLElement
  const press = (key: string, init: KeyboardEventInit = {}) => act(async () => {
    (document.activeElement ?? list).dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }))
  })
  const option = (label: string) => [...document.querySelectorAll('[role="option"]')].find((o) => o.textContent?.startsWith(label)) as HTMLElement
  expect(document.activeElement).toBe(list)
  // Row 1 opens the folder shown, so Enter on arrival would open it.
  expect(option('Open this folder').getAttribute('aria-selected')).toBe('true')
  expect(option('Open this folder').textContent).toContain('/home/u/app')
  await press('Backspace')
  expect(setup.listDir).toHaveBeenLastCalledWith({ kind: 'wsl', distro: 'Arch' }, '/home/u')
  expect(option('app').textContent).toBe('appopened last')
  // Digits pick the enabled rows: open here, app, site, new folder, go to a path.
  expect(document.body.textContent).toContain('1–5Pick')
  expect(document.body.textContent).toContain('EscClose')
  await press('ArrowDown')
  await press('ArrowRight')
  expect(setup.listDir).toHaveBeenLastCalledWith({ kind: 'wsl', distro: 'Arch' }, '/home/u/app')
  await press('l', { metaKey: true })
  expect((document.querySelector('input[aria-label="Folder path"]') as HTMLInputElement).value).toBe('/home/u/app')
  // The path field takes the digits and Escape leaves it first.
  expect(document.body.textContent).not.toContain('Pick')
  expect(document.body.textContent).toContain('EscBack')
  act(() => root.unmount())
  host.remove()
})
