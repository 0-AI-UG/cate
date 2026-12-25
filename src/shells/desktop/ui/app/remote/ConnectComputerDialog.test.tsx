import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act, StrictMode } from 'react'
import { machineKey, type MachineSetup } from '@runtime/daemon/contract'
import { installClientApp, type ClientApp } from '../app'
import { INITIAL_UI_STATE, useUIStore, type ConnectComputerRequest } from '../state/uiStore'
import { installFakeApp, thisComputer } from '../../../../../test/fakeClientApp'
import { ConnectComputerDialog } from './ConnectComputerDialog'

const pairing = vi.hoisted(() => ({ pairMachine: vi.fn(async () => 'paired:m') }))
vi.mock('@client/machines', async (original) => ({ ...await original<object>(), pairMachine: pairing.pairMachine, pairErrorMessage: (err: Error) => err.message }))

let host: HTMLDivElement
let root: Root

function fakeSetup(distros: string[] = [], sshHosts: object[] = []) {
  return {
    ensureRuntime: vi.fn(async (_machine: unknown): Promise<unknown> => ({ home: '/home/u' })),
    wslDistros: vi.fn(async () => distros),
    sshHosts: vi.fn(async () => sshHosts),
    cancel: vi.fn(async (_machine: unknown) => {}),
  }
}

async function show(options: { setup?: ReturnType<typeof fakeSetup>; pair?: boolean; request?: ConnectComputerRequest; machines?: (typeof thisComputer)[] } = {}) {
  const app = installFakeApp({
    machines: options.machines,
    app: {
      ...(options.setup ? { setup: options.setup as unknown as MachineSetup } : {}),
      ...(options.pair ? { pair: vi.fn() as unknown as ClientApp['pair'] } : {}),
    },
  })
  useUIStore.setState({ ...INITIAL_UI_STATE, sidebarHidden: true, connectComputer: options.request ?? {} })
  await act(async () => root.render(<StrictMode><ConnectComputerDialog /></StrictMode>))
  return app
}

const options = () => [...document.querySelectorAll<HTMLElement>('[role="option"]')]
const option = (label: string) => options().find((o) => o.textContent?.startsWith(label))!
const input = (label: string) => document.querySelector<HTMLInputElement>(`input[aria-label="${label}"]`)
const submit = () => act(async () => { document.querySelector('form')!.requestSubmit() })
const type = (field: HTMLInputElement, value: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, value)
  field.dispatchEvent(new Event('input', { bubbles: true }))
})
async function connectSsh(command: string) {
  await act(async () => option('SSH…').click())
  await type(input('SSH command')!, command)
  await submit()
}

beforeEach(() => {
  pairing.pairMachine.mockReset().mockResolvedValue('paired:m')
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

it('offers every way in one place: a code or link, SSH, and the machines it finds', async () => {
  await show({ pair: true, setup: fakeSetup(['Ubuntu'], [{ alias: 'prod' }]) })
  expect(options().map((o) => o.textContent)).toEqual([
    expect.stringContaining('Code or link…'), expect.stringContaining('SSH…'), expect.stringContaining('prod'), expect.stringContaining('Ubuntu'),
  ])
})

it('offers only what the shell can do', async () => {
  await show({ pair: true })
  expect(options().map((o) => o.textContent)).toEqual([expect.stringContaining('Code or link…')])
})

it('leaves out machines that are known already', async () => {
  await show({ setup: fakeSetup([], [{ alias: 'prod' }, { alias: 'orb' }]), machines: [thisComputer, { ...thisComputer, kind: 'ssh', key: machineKey({ kind: 'ssh', target: { destination: 'orb' } }), name: 'orb' }] })
  expect(option('prod')).toBeTruthy()
  expect(option('orb')).toBeUndefined()
})

it('pairs with the code of an opened link once the person says so, then shows the computer in the sidebar', async () => {
  await show({ pair: true, request: { code: 'cate://pair?token' } })
  expect(input('Pairing code')!.value).toBe('cate://pair?token')
  expect(pairing.pairMachine).not.toHaveBeenCalled()
  await submit()
  expect(pairing.pairMachine).toHaveBeenCalledExactlyOnceWith('cate://pair?token', expect.objectContaining({ pair: expect.any(Function) }))
  expect(useUIStore.getState()).toMatchObject({ connectComputer: null, sidebarHidden: false })
})

it('keeps the code and says why when pairing fails', async () => {
  await show({ pair: true, request: { code: 'my-token' } })
  pairing.pairMachine.mockRejectedValueOnce(new Error('This code expired.'))
  await submit()
  expect(document.querySelector('[role="alert"]')!.textContent).toBe('This code expired.')
  expect(input('Pairing code')!.value).toBe('my-token')
  expect(input('Pairing code')!.disabled).toBe(false)
})

it('remembers an SSH machine once it answers, then asks for a folder on it', async () => {
  const setup = fakeSetup()
  let answer!: () => void
  setup.ensureRuntime.mockImplementation(() => new Promise((resolve) => { answer = () => resolve({ home: '/home/u' }) }))
  const app = await show({ setup })
  await connectSsh('ssh -p 2222 u@box')
  const box = { kind: 'ssh', target: { destination: 'u@box', port: 2222 } }
  expect(setup.ensureRuntime).toHaveBeenLastCalledWith(box)
  expect(document.body.textContent).toContain('Connecting to')
  expect(app.machines.addMachine).not.toHaveBeenCalled()
  await act(async () => answer())
  // StrictMode's first run was cancelled and adds nothing.
  expect(app.machines.addMachine).toHaveBeenCalledExactlyOnceWith(box)
  expect(useUIStore.getState()).toMatchObject({ connectComputer: null, folderMachine: 'ssh:new' })
})

it('a machine that cannot be set up is not remembered and can be tried again', async () => {
  const setup = fakeSetup(['Ubuntu'])
  setup.ensureRuntime.mockRejectedValue(new Error('u@box refused the login.'))
  const app = await show({ setup })
  await act(async () => option('Ubuntu').click())
  expect(document.querySelector('[role="alert"]')!.textContent).toContain('refused the login')
  expect(app.machines.addMachine).not.toHaveBeenCalled()
  setup.ensureRuntime.mockResolvedValue({ home: '/home/u' })
  await act(async () => option('Try again').click())
  expect(app.machines.addMachine).toHaveBeenCalledExactlyOnceWith({ kind: 'wsl', distro: 'Ubuntu' })
})

it('Escape goes back and stops what still runs on the machine', async () => {
  const setup = fakeSetup(['Ubuntu'])
  setup.ensureRuntime.mockImplementation(() => new Promise(() => {}))
  await show({ setup })
  await act(async () => option('Ubuntu').click())
  setup.cancel.mockClear()
  await act(async () => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })) })
  expect(setup.cancel).toHaveBeenCalledExactlyOnceWith({ kind: 'wsl', distro: 'Ubuntu' })
  expect(option('Ubuntu')).toBeTruthy()
})

it('refuses an ssh command it cannot read', async () => {
  const setup = fakeSetup()
  await show({ setup })
  await connectSsh('ssh -o ProxyCommand=x box')
  expect(document.querySelector('[role="alert"]')!.textContent).toContain('~/.ssh/config')
  expect(setup.ensureRuntime).not.toHaveBeenCalled()
})

it('opening one field collapses the other, and Escape leaves the field first', async () => {
  await show({ pair: true, setup: fakeSetup() })
  await act(async () => option('SSH…').click())
  expect(input('SSH command')).toBe(document.activeElement)
  await act(async () => option('Code or link…').click())
  expect(input('SSH command')).toBeNull()
  const code = input('Pairing code')!
  expect(code).toBe(document.activeElement)
  await act(async () => { code.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })) })
  expect(input('Pairing code')).toBeNull()
  expect(useUIStore.getState().connectComputer).not.toBeNull()
  expect(document.activeElement).toBe(document.querySelector('[role="listbox"]'))
})
