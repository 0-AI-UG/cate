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
import { GeneralPage } from './pages/clientPages'
import { clientSettingsTable } from '../../../settings'

let host: HTMLDivElement
let root: Root
const stops: (() => void)[] = []

const page = (over: Partial<SettingsPage> & Pick<SettingsPage, 'id' | 'title'>): SettingsPage => ({
  scope: 'client',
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

  it('lists the workspaces\' pages, then the personal ones, each in their order', () => {
    stops.push(registerSettingsPage(page({ id: 'shortcuts', title: 'Shortcuts', order: 99 })))
    stops.push(registerSettingsPage(page({ id: 'appearance', title: 'Appearance', order: 1 })))
    stops.push(registerSettingsPage(page({ id: 'cli', title: 'CLI', scope: 'machine', order: 0 })))
    expect(settingsPages().map((p) => p.id)).toEqual(['cli', 'appearance', 'shortcuts'])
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
      scope: 'machine',
      component: ({ machine, workspaceId }: SettingsPageProps) => <SettingRow label={`cli of ${machine} through ${workspaceId}`}><span /></SettingRow>,
    })))
  })

  const computerPicker = () => document.body.querySelector<HTMLButtonElement>('button[aria-label="Computer"], button[aria-label^="Computer:"]')
  const pickComputer = (name: string) => {
    act(() => computerPicker()!.click())
    act(() => [...document.body.querySelectorAll<HTMLElement>('[role="option"]')].find((option) => option.textContent === name)!.click())
  }

  const nav = () => Object.fromEntries([...document.body.querySelectorAll('nav [role="group"]')].map((group) => [
    group.getAttribute('aria-label'), [...group.querySelectorAll('button:not([aria-haspopup])')].map((button) => button.textContent)]))
  const computerGroup = () => document.body.querySelector<HTMLElement>('[data-scope="machine"]')!

  it('keeps personal settings apart from those of the workspaces', () => {
    act(() => root.render(<SettingsWindow workspaceId={null} onClose={() => {}} />))
    expect(nav()).toEqual({ Workspaces: ['CLI'], Personal: ['Appearance', 'Notifications'] })
    expect(computerGroup().textContent).toContain('in every workspace on this computer')
    expect(computerGroup().textContent).not.toContain('Appearance row')
    expect(document.body.textContent).toContain('cli of this through null')
    expect(computerPicker()).toBeNull()
  })

  it('with several computers, one picker says whose settings show, starting with the shown workspace\'s', () => {
    installFakeApp(several)
    act(() => root.render(<SettingsWindow workspaceId="paired:m/b" onClose={() => {}} />))
    expect(document.body.textContent).toContain('cli of paired:m through paired:m/b')
    expect(nav()).toMatchObject({ 'Workspaces on Studio': ['CLI'] })
    expect(computerGroup().querySelector('h2')!.textContent).toBe('Workspaces on Studio')
    pickComputer('Workspaces on this computer')
    expect(document.body.textContent).toContain('cli of this through this/a')
    expect(computerGroup().querySelector('h2')!.textContent).toBe('Workspaces on this computer')
  })

  it('shows a section\'s first page under the section\'s heading, and other pages at the top', () => {
    const shown: string[] = []
    const scroll = vi.fn(function (this: HTMLElement) { shown.push(this.dataset.scope ?? this.id) })
    Element.prototype.scrollIntoView = scroll as never
    try {
      act(() => root.render(<SettingsWindow workspaceId={null} onClose={() => {}} />))
      for (const title of ['Notifications', 'CLI']) act(() => [...document.body.querySelectorAll<HTMLButtonElement>('nav button')].find((button) => button.textContent === title)!.click())
      expect(shown.slice(-2)).toEqual(['settings-section-notifications', 'machine'])
    } finally {
      delete (Element.prototype as Partial<Element>).scrollIntoView
    }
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
    expect(nav()).toMatchObject({ 'Workspaces on Studio': [] })
    act(() => [...document.body.querySelectorAll('button')].find((button) => button.textContent === 'Reconnect')!.click())
    expect(app.machines.connect).toHaveBeenCalledExactlyOnceWith('paired:m')
  })

  it('offers for a computer that is not connected what its menu does', () => {
    installFakeApp({ machines: [thisComputer, pairedComputer('m', 'Studio', { kind: 'refused', message: 'no', unpaired: true })] })
    act(() => root.render(<SettingsWindow workspaceId={null} machine="paired:m" onClose={() => {}} />))
    const actions = () => [...document.body.querySelectorAll('[data-scope="machine"] button')].map((button) => button.textContent)
    expect(actions()).toEqual(['Pair again…', 'Reconnect'])
    act(() => { installFakeApp({ machines: [thisComputer, pairedComputer('m', 'Studio', { kind: 'incompatible', runtimeVersion: '1.0.0' })] }) })
    act(() => root.render(<SettingsWindow key="old" workspaceId={null} machine="paired:m" onClose={() => {}} />))
    expect(actions()).toEqual(['Update…'])
  })

  it('shows no settings of a computer before it said them', () => {
    let say = (_event: unknown) => {}
    const settings = { subscribe: () => ({ onEvent: (listener: typeof say) => { say = listener; return () => {} }, cancel: () => {}, done: new Promise(() => {}) }) }
    installFakeApp({ api: { this: { settings } } })
    act(() => root.render(<SettingsWindow workspaceId={null} section="cli" onClose={() => {}} />))
    expect(document.body.textContent).not.toContain('cli of')
    act(() => say({ kind: 'snapshot', rev: 0, snapshot: {} }))
    expect(document.body.textContent).toContain('cli of this')
    // The page asked for is the active one once it is there.
    expect(document.body.querySelector('nav [aria-current="page"]')!.textContent).toBe('CLI')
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
    act(() => root.render(<GeneralPage />))
    const picker = () => host.querySelector<HTMLButtonElement>('[aria-haspopup="listbox"]')!
    const pick = (label: string) => {
      act(() => picker().click())
      act(() => [...document.body.querySelectorAll<HTMLElement>('[role="option"]')].find((option) => option.textContent === label)!.click())
    }
    expect(picker().textContent).toBe('When Cate is in the background')
    pick('Always')
    expect([store.get('notificationsEnabled'), store.get('notifyOnlyWhenUnfocused')]).toEqual([true, false])
    pick('Off')
    expect(store.get('notificationsEnabled')).toBe(false)
    expect(picker().textContent).toBe('Off')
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
