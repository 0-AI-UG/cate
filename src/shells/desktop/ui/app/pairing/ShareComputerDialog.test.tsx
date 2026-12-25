import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act } from 'react'
import type { ChannelEvent } from '@kernel/rpc/contract'
import { machineSettingsTable, type MachineSettings } from '@panels/settings'
import { NETWORK_ACCESS } from '../../runtime/daemon'
import { installMockClientUi } from '../../../../../test/clientUi'
import type { MachineDevice } from '@runtime/pairing/contract'
import { createClientIdentity, installClientIdentity } from '@client/connections'
import { installClientApp } from '../app'
import { installFakeApp, thisComputer } from '../../../../../test/fakeClientApp'
import { ShareComputerDialog, ShareComputerPanel } from './ShareComputerDialog'
import { useUIStore } from '../state/uiStore'

type Event = ChannelEvent<MachineSettings, Partial<MachineSettings>>

let host: HTMLDivElement
let root: Root

function fakeMachine(lifetimeMs = 600_000) {
  const watchers = new Set<(list: MachineDevice[]) => void>()
  let listener: ((e: Event) => void) | null = null
  let rev = 0
  let devices: MachineDevice[] = [
    { publicKey: 'aa', fingerprint: 'fp-phone', name: 'Anton phone', admittedBy: 'pairing', addedAt: 1, lastSeen: 2 },
    { publicKey: 'bb', fingerprint: 'fp-laptop', name: 'Laptop', admittedBy: 'machineUser', addedAt: 1, lastSeen: 2 },
  ]
  const calls: string[] = []
  const api = {
    runtime: { clients: () => ({ onEvent: (l: (clients: unknown[]) => void) => { l([{ device: { publicKey: 'aa', name: 'Anton phone' } }]); return () => {} }, done: new Promise(() => {}), cancel: () => {} }) },
    settings: {
      set: vi.fn(async ({ key, value }: { key: string; value: unknown }) => {
        calls.push(`set ${key}=${String(value)}`)
        listener?.({ kind: 'change', rev: ++rev, change: { [key]: value } })
      }),
      subscribe: () => ({
        onEvent: (l: (e: Event) => void) => {
          listener = l
          queueMicrotask(() => l({ kind: 'snapshot', rev, snapshot: { ...machineSettingsTable.defaults } }))
          return () => { listener = null }
        },
        cancel: () => {},
        done: new Promise(() => {}),
      }),
    },
    pairing: {
      createSecret: vi.fn(async ({ mode, acknowledged }: { mode: string; acknowledged?: boolean }) => {
        calls.push(`createSecret ${mode}${acknowledged === true ? '' : ' unacknowledged'}`)
        return { uri: 'cate://pair?r=abcdefghijklmnop', code: 'abcd-efgh-ijkl-mnop-qrst-uvwx-yz23-4567', expiresAt: Date.now() + lifetimeMs }
      }),
      // The runtime sends the list, then again on every change.
      watch: vi.fn(() => ({
        onEvent: (l: (event: { kind: 'snapshot'; snapshot: MachineDevice[] } | { kind: 'change'; change: MachineDevice[] }) => void) => {
          const watcher = (list: MachineDevice[]) => l({ kind: 'change', change: list })
          watchers.add(watcher)
          queueMicrotask(() => l({ kind: 'snapshot', snapshot: devices }))
          return () => watchers.delete(watcher)
        },
        done: new Promise(() => {}),
        cancel: () => watchers.clear(),
      })),
      revoke: vi.fn(async ({ deviceKey }: { deviceKey: string }) => {
        devices = devices.filter((d) => d.publicKey !== deviceKey)
        for (const l of watchers) l(devices)
        return { removed: true }
      }),
    },
  }
  installFakeApp({ api: { this: api } })
  return { api, calls }
}

const button = (label: string) => [...host.querySelectorAll('button')].find((b) => b.textContent?.includes(label)) as HTMLButtonElement | undefined

const flush = () => act(async () => { await new Promise((r) => setTimeout(r, 0)) })

beforeEach(() => {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  installClientIdentity(createClientIdentity({ device: { name: 'Laptop', publicKey: 'bb' }, features: [] }))
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  installClientApp(null)
  installClientIdentity(null)
})

const row = (label: string) => button(label)!

describe('Sharing a computer and its devices', () => {
  it('makes nothing until a code is asked for; it turns on access from anywhere, then shows the code, QR and expiry', async () => {
    const { calls } = fakeMachine()
    installMockClientUi()
    act(() => root.render(<ShareComputerPanel machine="this" />))
    await flush()
    expect(host.querySelector('[role="radio"][aria-checked="true"]')?.textContent).toContain(NETWORK_ACCESS[0].label)
    expect(host.textContent).toContain('A connected device can open every workspace on this computer and use it as you.')
    expect(calls).toEqual([])
    await act(async () => { row('Pair a device').click() })
    await flush()
    expect(calls).toEqual(['set runtimeNetwork=cateConnect', 'createSecret cateConnect'])
    expect(host.textContent).toContain('ABCD-EFGH-IJKL-MNOP-QRST-UVWX-YZ23-4567')
    expect(host.textContent).toContain('Scan with your iPhone camera, or type the code in Connect to a Computer')
    expect(host.querySelector('[data-testid="pairing-qr"] svg')).not.toBeNull()
    expect(host.querySelector('[role="radio"][aria-checked="true"]')?.textContent).toContain('Anywhere')
    expect(row('Pair a device').getAttribute('aria-expanded')).toBe('true')
  })

  it('a digit picks a row', async () => {
    const { calls } = fakeMachine()
    installMockClientUi()
    act(() => root.render(<ShareComputerPanel machine="this" />))
    await flush()
    const list = host.querySelector('[data-list-row]')!.closest('[tabindex="-1"]:not([data-list-row])') as HTMLElement
    expect([...host.querySelectorAll<HTMLElement>('[data-list-row]')].map((row) => row.dataset.key)).toEqual(['1', '2', '3', '4'])
    await act(async () => { list.dispatchEvent(new KeyboardEvent('keydown', { key: '4', bubbles: true })) })
    await flush()
    expect(row('Pair a device').getAttribute('aria-expanded')).toBe('true')
    expect(calls).toEqual(['set runtimeNetwork=cateConnect', 'createSecret cateConnect'])
  })

  it('copies the displayed pairing code and confirms the copy', async () => {
    fakeMachine()
    const ui = installMockClientUi()
    act(() => root.render(<ShareComputerPanel machine="this" />))
    await flush()
    await act(async () => { row('Pair a device').click() })
    await flush()
    const copy = host.querySelector('[aria-label="Copy pairing code"]') as HTMLButtonElement
    expect(copy).not.toBeNull()
    await act(async () => copy.click())
    expect(ui.writeClipboard).toHaveBeenCalledWith('ABCD-EFGH-IJKL-MNOP-QRST-UVWX-YZ23-4567')
    expect(host.querySelector('[aria-label="Copied"]')).not.toBeNull()
    expect(host.textContent).toContain('Pairing code copied')
  })

  it('disables copying an expired code', async () => {
    fakeMachine(-1)
    const ui = installMockClientUi()
    act(() => root.render(<ShareComputerPanel machine="this" />))
    await flush()
    await act(async () => { row('Pair a device').click() })
    await flush()
    const copy = host.querySelector('[aria-label="Copy pairing code"]') as HTMLButtonElement
    expect(copy.disabled).toBe(true)
    expect(button('New code')).toBeDefined()
    act(() => copy.click())
    expect(ui.writeClipboard).not.toHaveBeenCalled()
  })

  it('renews the code when it runs out; changing the access drops the shown code', async () => {
    const { calls } = fakeMachine(50)
    installMockClientUi({ confirm: vi.fn(async () => true) })
    act(() => root.render(<ShareComputerPanel machine="this" />))
    await flush()
    await act(async () => { row('Pair a device').click() })
    await flush()
    expect(host.textContent).toContain('ABCD-EFGH')

    await act(async () => { await new Promise((r) => setTimeout(r, 80)) })
    await flush()
    expect(calls.slice(0, 3)).toEqual(['set runtimeNetwork=cateConnect', 'createSecret cateConnect', 'createSecret cateConnect'])

    const nearby = [...host.querySelectorAll('[role="radio"]')].find((b) => b.textContent?.includes('Nearby')) as HTMLButtonElement
    await act(async () => { nearby.click() })
    await flush()
    expect(host.textContent).not.toContain('ABCD-EFGH')
    expect(row('Pair a device').getAttribute('aria-expanded')).toBe('false')
    expect(calls.at(-1)).toBe('set runtimeNetwork=sameNetwork')
  })

  it('widens access at once and asks before narrowing it', async () => {
    const { calls } = fakeMachine()
    const ui = installMockClientUi({ confirm: vi.fn(async () => false) })
    act(() => root.render(<ShareComputerPanel machine="this" />))
    await flush()
    const radio = (label: string) => [...host.querySelectorAll('[role="radio"]')].find((b) => b.textContent?.includes(label)) as HTMLButtonElement
    await act(async () => { radio('Anywhere').click() })
    await flush()
    expect(calls).toEqual(['set runtimeNetwork=cateConnect'])
    expect(ui.confirm).not.toHaveBeenCalled()
    await act(async () => { radio(NETWORK_ACCESS[0].label).click() })
    await flush()
    expect(ui.confirm).toHaveBeenCalled()
    expect(calls).toEqual(['set runtimeNetwork=cateConnect'])
  })

  it('says who is here now as the machine does, also for a device in no workspace', async () => {
    fakeMachine()
    act(() => root.render(<ShareComputerPanel machine="this" />))
    await flush()
    expect(host.querySelector('[data-device-key="aa"]')!.textContent).toContain('here now')
    expect(host.querySelector('[data-device-key="bb"]')!.textContent).not.toContain('here now')
  })

  it('offers no network access or code while the computer is not connected', () => {
    installFakeApp({ machines: [{ ...thisComputer, live: false, state: { kind: 'offline', lastSeen: null, retrying: false } }] })
    useUIStore.getState().openShareComputer('this')
    act(() => root.render(<ShareComputerDialog />))
    expect(document.body.textContent).toContain('This computer is not connected.')
    expect(document.body.querySelector('[role="radio"]')).toBeNull()
    expect(button('Pair a device')).toBeUndefined()
    act(() => useUIStore.getState().openShareComputer(null))
  })

  it('lists every device, this one marked, and revokes after confirmation', async () => {
    const { api } = fakeMachine()
    const ui = installMockClientUi({ confirm: vi.fn(async () => true) })
    act(() => root.render(<ShareComputerPanel machine="this" />))
    await flush()
    expect(host.textContent).toContain('Anton phone')
    expect(host.textContent).toContain('Laptop (this device)')
    expect(host.textContent).toContain("as this computer's user")
    await act(async () => { (host.querySelector('[aria-label="Remove Anton phone"]') as HTMLButtonElement).click() })
    await flush()
    expect(ui.confirm).toHaveBeenCalled()
    expect(api.pairing.revoke).toHaveBeenCalledWith({ deviceKey: 'aa' })
    expect(host.textContent).not.toContain('Anton phone')
    expect(host.textContent).toContain('Laptop')
  })
})
