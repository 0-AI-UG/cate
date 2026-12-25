import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act } from 'react'
import { Settings2 } from 'lucide-react'
import { SettingRow, Toggle } from '../../kernel/interaction'
import { createMemoryDeviceStore } from '@kernel/state/contract'
import { createClientSettingsStore } from '@kernel/settings/client'
import { installClientSettings, useClientSetting, setClientSetting } from '../../kernel/settings'
import { SettingsWindow } from './SettingsWindow'
import { registerSettingsPage, resolveSectionId, settingsPages, type SettingsPage, type SettingsPageProps } from './registry'
import { installClientApp } from '../app'
import { installFakeApp, pairedComputer, thisComputer, type FakeAppOptions } from '../../../../../test/fakeClientApp'
import { ComputerSettings } from './ComputerSettings'
import { NotificationsPage } from './pages/clientPages'
import { clientSettingsTable } from '../../../settings'

let host: HTMLDivElement
let root: Root
const stops: (() => void)[] = []

const page = (over: Partial<SettingsPage> & Pick<SettingsPage, 'id' | 'title'>): SettingsPage => ({
  icon: Settings2,
  order: 0,
  component: () => <SettingRow label={`${over.title} row`}><span /></SettingRow>,
  ...over,
})

function type(input: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
  act(() => {
    setter.call(input, value)
    input.dispatchEvent(new Event('input', { bubbles: true }))
  })
}

const several: FakeAppOptions = { machines: [thisComputer, pairedComputer('m', 'Studio')], open: ['this/a', 'paired:m/b'] }

beforeEach(() => {
  installFakeApp()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  for (const stop of stops.splice(0)) stop()
  installClientSettings(null)
  installClientApp(null)
})

describe('settings page registry', () => {
  const pages = [
    page({ id: 'appearance', title: 'Appearance' }),
    page({ id: 'cli', title: 'CLI' }),
    page({ id: 'canvas', title: 'Canvas' }),
  ]

  it('lists pages in their order', () => {
    stops.push(registerSettingsPage(page({ id: 'shortcuts', title: 'Shortcuts', order: 99 })))
    stops.push(registerSettingsPage(page({ id: 'cli', title: 'CLI', order: 1 })))
    expect(settingsPages().map((p) => p.id)).toEqual(['cli', 'shortcuts'])
  })

  it('resolves a section by id or title, falling back to the first page', () => {
    expect(resolveSectionId('CLI', pages)).toBe('cli')
    expect(resolveSectionId('canvas', pages)).toBe('canvas')
    expect(resolveSectionId('nope', pages)).toBe('appearance')
    expect(resolveSectionId(undefined, pages)).toBe('appearance')
  })
})

describe('SettingsWindow', () => {
  beforeEach(() => {
    stops.push(registerSettingsPage(page({ id: 'appearance', title: 'Appearance' })))
    stops.push(registerSettingsPage(page({ id: 'notifications', title: 'Notifications' })))
    stops.push(registerSettingsPage(page({
      id: 'cli',
      title: 'CLI',
      component: ({ machine, workspaceId }: SettingsPageProps) => (
        <ComputerSettings machine={machine}><SettingRow label={`cli of ${machine} through ${workspaceId}`}><span /></SettingRow></ComputerSettings>
      ),
    })))
  })

  const computerPicker = () => document.body.querySelector<HTMLButtonElement>('button[aria-label="Computer"], button[aria-label^="Computer:"]')
  const pickComputer = (name: string) => {
    act(() => computerPicker()!.click())
    act(() => [...document.body.querySelectorAll<HTMLElement>('[role="option"]')].find((option) => option.textContent === name)!.click())
  }

  it('is one list of topics, which names no computer while there is one', () => {
    act(() => root.render(<SettingsWindow workspaceId={null} onClose={() => {}} />))
    expect([...document.body.querySelectorAll('nav button')].map((button) => button.textContent)).toEqual(['Appearance', 'Notifications', 'CLI'])
    expect(document.body.textContent).toContain('cli of this through null')
    expect(document.body.textContent).not.toContain('This computer')
    expect(computerPicker()).toBeNull()
  })

  it('with several computers, one picker says whose settings show, starting with the shown workspace\'s', () => {
    installFakeApp(several)
    act(() => root.render(<SettingsWindow workspaceId="paired:m/b" onClose={() => {}} />))
    expect(document.body.textContent).toContain('cli of paired:m through paired:m/b')
    expect(document.body.textContent).toContain('On Studio')
    pickComputer('This computer')
    expect(document.body.textContent).toContain('cli of this through this/a')
    expect(document.body.textContent).toContain('On This computer')
  })

  it('opens for the computer it was asked for', () => {
    installFakeApp(several)
    act(() => root.render(<SettingsWindow workspaceId="this/a" machine="paired:m" onClose={() => {}} />))
    expect(document.body.textContent).toContain('cli of paired:m through paired:m/b')
  })

  it('shows no settings of a computer that is not connected, and connects to it', () => {
    const app = installFakeApp({ machines: [thisComputer, { ...pairedComputer('m', 'Studio'), state: null, live: false }] })
    act(() => root.render(<SettingsWindow workspaceId={null} machine="paired:m" onClose={() => {}} />))
    expect(document.body.textContent).toContain('Studio is not connected.')
    expect(document.body.textContent).not.toContain('cli of')
    expect(document.body.textContent).toContain('Appearance row')
    act(() => [...document.body.querySelectorAll('button')].find((button) => button.textContent === 'Reconnect')!.click())
    expect(app.machines.connect).toHaveBeenCalledExactlyOnceWith('paired:m')
  })

  it('offers for a computer that is not connected what its menu does', () => {
    installFakeApp({ machines: [thisComputer, pairedComputer('m', 'Studio', { kind: 'refused', message: 'no', unpaired: true })] })
    act(() => root.render(<SettingsWindow workspaceId={null} machine="paired:m" onClose={() => {}} />))
    const actions = () => [...document.body.querySelectorAll('[data-computer] button')].map((button) => button.textContent)
    expect(actions()).toEqual(['Pair again…', 'Reconnect'])
    act(() => { installFakeApp({ machines: [thisComputer, pairedComputer('m', 'Studio', { kind: 'incompatible', runtimeVersion: '1.0.0' })] }) })
    act(() => root.render(<SettingsWindow key="old" workspaceId={null} machine="paired:m" onClose={() => {}} />))
    expect(actions()).toEqual(['Update…'])
  })

  it('shows no settings of a computer before it said them', () => {
    let say = (_event: unknown) => {}
    const settings = { subscribe: () => ({ onEvent: (listener: typeof say) => { say = listener; return () => {} }, cancel: () => {}, done: new Promise(() => {}) }) }
    installFakeApp({ api: { this: { settings } } })
    act(() => root.render(<SettingsWindow workspaceId={null} onClose={() => {}} />))
    expect(document.body.textContent).not.toContain('cli of')
    act(() => say({ kind: 'snapshot', rev: 0, snapshot: {} }))
    expect(document.body.textContent).toContain('cli of this')
  })

  it('filters rows by the search and hides empty pages', () => {
    act(() => root.render(<SettingsWindow workspaceId={null} onClose={() => {}} />))
    type(document.body.querySelector('input[type="search"]') as HTMLInputElement, 'notif')
    const appearance = document.body.querySelector('[data-section-id="appearance"]') as HTMLElement
    const notifications = document.body.querySelector('[data-section-id="notifications"]') as HTMLElement
    expect(appearance.hidden).toBe(true)
    expect(notifications.hidden).toBe(false)
  })

  it('clears the search on Escape, then closes', () => {
    const onClose = vi.fn()
    act(() => root.render(<SettingsWindow workspaceId={null} onClose={onClose} />))
    const input = document.body.querySelector('input[type="search"]') as HTMLInputElement
    type(input, 'x')
    act(() => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })) })
    expect(onClose).not.toHaveBeenCalled()
    expect(input.value).toBe('')
    act(() => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })) })
    expect(onClose).toHaveBeenCalledTimes(1)
  })
})

describe('client settings hooks and pages', () => {
  it('edits a client setting through the installed store', async () => {
    const device = createMemoryDeviceStore()
    const store = createClientSettingsStore(device, clientSettingsTable)
    await store.load()
    installClientSettings(store)
    act(() => root.render(<NotificationsPage />))
    const toggles = [...host.querySelectorAll('[role="switch"]')] as HTMLButtonElement[]
    expect(toggles[0].getAttribute('aria-checked')).toBe('true')
    act(() => { toggles[0].click() })
    expect(store.get('notificationsEnabled')).toBe(false)
    expect(host.querySelectorAll('[role="switch"]')[0].getAttribute('aria-checked')).toBe('false')
  })

  it('re-renders on outside edits', async () => {
    const device = createMemoryDeviceStore()
    const store = createClientSettingsStore(device, clientSettingsTable)
    await store.load()
    installClientSettings(store)
    function Probe() {
      const on = useClientSetting('snapToGrid')
      return <Toggle checked={on} onChange={(v) => setClientSetting('snapToGrid', v)} label="snap" />
    }
    act(() => root.render(<Probe />))
    act(() => device.change('settings', { snapToGrid: true }))
    expect(host.querySelector('[role="switch"]')!.getAttribute('aria-checked')).toBe('true')
  })
})
