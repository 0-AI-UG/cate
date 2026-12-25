import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createRoot, type Root } from 'react-dom/client'
import { act } from 'react'
import { installClientApp } from '../app'
import { installFakeApp, pairedComputer, thisComputer, workspaceEntry } from '../../../../../test/fakeClientApp'
import { registerOverlay } from '../overlays'
import { INITIAL_UI_STATE, useUIStore } from '../state/uiStore'
import { Sidebar } from './Sidebar'
import { machineSettingsTable } from '@panels/settings'
import { createClientIdentity, installClientIdentity } from '@client/connections'
import { createMemoryDeviceStore } from '@kernel/state/contract'
import { ContextMenuHost, showMessage } from '../../kernel/interaction'
import { createUiStateStore, installUiState } from '../../kernel/state'

vi.mock('../../kernel/interaction', async (original) => ({ ...await original<object>(), showMessage: vi.fn(async () => 0) }))

let host: HTMLDivElement
let root: Root
let app: ReturnType<typeof installFakeApp>

const cate = workspaceEntry('this/cate', { lastOpenedAt: 2 })
const site = workspaceEntry('this/site')
const docs = workspaceEntry('this/docs')
const api = workspaceEntry('paired:abc/api')
const studio = pairedComputer('abc', 'Studio')

const rowOf = (name: string) =>
  [...host.querySelectorAll('[role="treeitem"]')].find((el) => el.textContent?.includes(name)) as HTMLElement
const heading = (key: string) => host.querySelector<HTMLElement>(`[data-machine="${key}"]`)!

function drag(element: HTMLElement, type: string): void {
  const event = new Event(type, { bubbles: true, cancelable: true })
  Object.defineProperties(event, { dataTransfer: { value: { setData: () => {}, effectAllowed: '', dropEffect: '' } }, clientY: { value: 0 } })
  act(() => { element.dispatchEvent(event) })
}

beforeEach(async () => {
  vi.mocked(showMessage).mockClear()
  const ui = createUiStateStore(createMemoryDeviceStore())
  await ui.load()
  installUiState(ui)
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  installClientIdentity(createClientIdentity({ device: { name: 'My Mac', publicKey: 'mine' }, features: [] }))
  app = installFakeApp({ entries: [cate, site, docs] })
  useUIStore.setState(INITIAL_UI_STATE)
})

afterEach(() => {
  act(() => root.unmount())
  host.remove()
  installClientApp(null)
  installClientIdentity(null)
  installUiState(null)
})

describe('Sidebar', () => {
  it('with no workspaces, the sidebar only says so: no headers, no "+"', () => {
    installFakeApp()
    act(() => root.render(<Sidebar />))
    expect(host.querySelectorAll('[data-machine], [role="treeitem"]')).toHaveLength(0)
    expect(host.textContent).toContain('No workspaces yet')
    expect(host.querySelector('[aria-label="Open Workspace…"]')).not.toBeNull()
  })

  it('with only this computer known, shows no machine heading and shares it from the bottom', () => {
    act(() => root.render(<Sidebar />))
    expect(host.querySelectorAll('[role="treeitem"]')).toHaveLength(3)
    expect(host.querySelectorAll('[data-machine]')).toHaveLength(0)
    expect(host.textContent).not.toContain('This computer')
    act(() => host.querySelector<HTMLButtonElement>('[aria-label="Share this computer"]')!.click())
    expect(useUIStore.getState().shareComputer).toBe('this')
  })

  it('the share button shows how the computer is shared and which other devices are connected, in a workspace or not', () => {
    const settings = (runtimeNetwork: string) => ({ subscribe: () => ({
      onEvent: (listener: (event: unknown) => void) => { listener({ kind: 'snapshot', rev: 0, snapshot: { ...machineSettingsTable.defaults, runtimeNetwork } }); return () => {} },
      cancel: () => {}, done: new Promise(() => {}),
    }) })
    const phone = { name: 'Anna Phone', publicKey: 'phone' }
    const share = () => host.querySelector<HTMLElement>('[data-share-mode]')!
    installFakeApp({ entries: [cate], api: { this: { settings: settings('sameNetwork') } } })
    act(() => root.render(<Sidebar key="lan" />))
    expect(share().getAttribute('aria-label')).toBe('Shared on this network')
    // The phone runs two clients; this device does not count.
    installFakeApp({ entries: [cate], api: { this: { settings: settings('cateConnect') } }, clients: { this: [{ name: 'My Mac', publicKey: 'mine' }, phone, phone] } })
    act(() => root.render(<Sidebar key="anywhere" />))
    expect(share().getAttribute('aria-label')).toBe('Shared from anywhere. Connected: Anna Phone')
    expect(share().textContent).toBe('AP')
  })

  it('leaves connection startup to the client when the sidebar mounts', async () => {
    await act(async () => { root.render(<Sidebar />) })
    expect(app.machines.open).not.toHaveBeenCalled()
    expect(useUIStore.getState().selectedWorkspaceId).toBeNull()
  })

  it('shows threads above the workspace list in one list', () => {
    act(() => root.render(<Sidebar />))
    expect(host.querySelector('[aria-label="Search"]')).not.toBeNull()
    expect(host.querySelector('[aria-label="Threads"] [aria-label="Workspaces"]')).not.toBeNull()
  })

  it('filters the workspace list by workspace name', () => {
    act(() => root.render(<Sidebar />))
    const input = host.querySelector('[aria-label="Search"]') as HTMLInputElement
    const type = (text: string) => act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, text)
      input.dispatchEvent(new Event('input', { bubbles: true }))
    })
    type('SIT')
    expect([...host.querySelectorAll('[role="treeitem"]')].map((el) => el.textContent)).toEqual([expect.stringContaining('site')])
    expect(rowOf('site').closest('[draggable]')!.getAttribute('draggable')).toBe('false')
    type('')
    expect(host.querySelectorAll('[role="treeitem"]')).toHaveLength(3)
    expect(rowOf('site').closest('[draggable]')!.getAttribute('draggable')).toBe('true')
  })

  it('lists workspaces running on the computer, opened here or not, apart from those not open', () => {
    installFakeApp({ entries: [cate, site, workspaceEntry('this/served', { open: true })], open: ['this/cate'] })
    act(() => root.render(<Sidebar />))
    const groupOf = (name: string) => rowOf(name).closest('[role="group"]')!.getAttribute('aria-label')
    expect(groupOf('cate')).toBe('Workspaces')
    expect(groupOf('served')).toBe('Workspaces')
    expect(groupOf('site')).toBe('Not open')
  })

  it('does not call a workspace not open while its computer cannot say', () => {
    installFakeApp({ machines: [{ ...thisComputer, state: { kind: 'stopped' }, live: false }], entries: [site] })
    act(() => root.render(<Sidebar />))
    expect(rowOf('site').closest('[role="group"]')!.getAttribute('aria-label')).toBe('Not connected')
    expect(host.textContent).not.toContain('Not open')
  })

  it('reorders workspaces by dragging a row', () => {
    act(() => root.render(<Sidebar />))
    const target = rowOf('cate').closest<HTMLElement>('[draggable]')!
    drag(rowOf('docs').closest<HTMLElement>('[draggable]')!, 'dragstart')
    drag(target, 'dragover')
    drag(target, 'drop')
    expect(app.machines.reorder).toHaveBeenCalledWith(['this/docs', 'this/cate', 'this/site'])
  })

  it('reorders a dragged workspace also when the list was refreshed meanwhile', () => {
    act(() => root.render(<Sidebar />))
    drag(rowOf('docs').closest<HTMLElement>('[draggable]')!, 'dragstart')
    act(() => app.set({ entries: [cate, site, docs].map((entry) => ({ ...entry })) }))
    const target = rowOf('cate').closest<HTMLElement>('[draggable]')!
    drag(target, 'dragover')
    drag(target, 'drop')
    expect(app.machines.reorder).toHaveBeenCalledWith(['this/docs', 'this/cate', 'this/site'])
  })

  it('opens and selects a workspace on click', async () => {
    act(() => root.render(<Sidebar />))
    await act(async () => { rowOf('site').click() })
    expect(app.machines.open).toHaveBeenCalledWith('this/site')
    expect(useUIStore.getState().selectedWorkspaceId).toBe('this/site')
  })

  it('multi-selects with Cmd/Ctrl-click and removes the selection with Delete, asking first', async () => {
    act(() => root.render(<Sidebar />))
    await act(async () => { rowOf('cate').click() })
    await act(async () => { rowOf('site').click() })
    act(() => {
      rowOf('cate').dispatchEvent(new MouseEvent('click', { bubbles: true, metaKey: true }))
      rowOf('site').dispatchEvent(new MouseEvent('click', { bubbles: true, metaKey: true }))
    })
    expect(rowOf('cate').closest('[data-workspace-id]')!.className).toContain('--surface-2')
    const container = host.querySelector('[data-sidebar-keynav]') as HTMLElement
    await act(async () => { container.dispatchEvent(new KeyboardEvent('keydown', { key: 'Delete', bubbles: true })) })
    expect(showMessage).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ message: 'Remove 2 workspaces?' }))
    expect(app.machines.remove.mock.calls).toEqual([['this/cate'], ['this/site']])
  })

  it('hides itself and toggles settings', () => {
    act(() => root.render(<Sidebar />))
    act(() => { (host.querySelector('[aria-label="Settings"]') as HTMLButtonElement).click() })
    expect(useUIStore.getState().overlay).toEqual({ view: 'settings' })
    act(() => { (host.querySelector('[aria-label="Hide sidebar"]') as HTMLButtonElement).click() })
    expect(useUIStore.getState().sidebarHidden).toBe(true)
    expect((host.querySelector('[data-app-sidebar]') as HTMLElement).style.width).toBe('0px')
  })

  it('shows buttons only for registered overlay views', () => {
    act(() => root.render(<Sidebar />))
    expect(host.querySelector('[aria-label="Usage"]')).toBeNull()
  })

  it('opens Repository from the first sidebar footer button', () => {
    const unregisterRepository = registerOverlay('pullRequests', () => null)
    const unregisterUsage = registerOverlay('usage', () => null)
    try {
      act(() => root.render(<Sidebar />))
      const buttons = host.querySelectorAll<HTMLButtonElement>('[aria-label="Repository"], [aria-label="Usage"], [aria-label="Settings"]')
      expect([...buttons].map((button) => button.ariaLabel)).toEqual(['Repository', 'Usage', 'Settings'])
      act(() => buttons[0].click())
      expect(useUIStore.getState().overlay).toEqual({ view: 'pullRequests' })
    } finally {
      act(() => {
        unregisterUsage()
        unregisterRepository()
      })
    }
  })
})

describe('Sidebar with several machines', () => {
  const render = (state = studio.state!) => {
    app = installFakeApp({ machines: [thisComputer, { ...studio, state, live: state.kind === 'connected' }], entries: [cate, site, api], open: ['this/cate', 'paired:abc/api'] })
    act(() => root.render(<><Sidebar /><ContextMenuHost /></>))
  }

  it('shows one heading per machine with its workspaces under it', () => {
    render()
    expect([...host.querySelectorAll('[data-machine]')].map((el) => el.textContent)).toEqual(['This computer', 'Studio'])
    const groupOf = (name: string) => rowOf(name).closest('[role="group"]')!.getAttribute('aria-label')
    expect(groupOf('cate')).toBe('This computer')
    expect(groupOf('site')).toBe('This computer')
    expect(groupOf('api')).toBe('Studio')
  })

  it('shows who is connected to another machine on its heading, to this one on the share button', () => {
    installFakeApp({ machines: [thisComputer, studio], entries: [cate, api], clients: { this: [{ name: 'Tablet', publicKey: 't' }], 'paired:abc': [{ name: 'Phone', publicKey: 'p' }] } })
    act(() => root.render(<Sidebar />))
    expect(heading('paired:abc').querySelector('[role="img"]')!.getAttribute('aria-label')).toBe('Connected: Phone')
    expect(heading('this').querySelector('[role="img"]')).toBeNull()
    expect(host.querySelector('[data-share-mode]')!.getAttribute('aria-label')).toBe('Share this computer. Connected: Tablet')
  })

  it('shows the state of a machine once, on its heading', () => {
    render({ kind: 'offline', lastSeen: null, retrying: false })
    expect(host.querySelectorAll('[data-machine-status]')).toHaveLength(1)
    expect(heading('paired:abc').querySelector('[data-machine-status]')!.textContent).toBe('Offline')
    expect(host.querySelector('[data-connection-status]')).toBeNull()
  })

  it('edits a workspace name only while its machine is connected', () => {
    const rename = () => {
      const row = rowOf('api')
      act(() => { row.querySelector('span[title]')!.dispatchEvent(new MouseEvent('dblclick', { bubbles: true })) })
      return host.querySelector('[role="treeitem"] input')
    }
    render({ kind: 'offline', lastSeen: null, retrying: false })
    expect(rename()).toBeNull()
    render()
    expect(rename()).not.toBeNull()
  })

  it('opens the folders of a machine without workspaces', () => {
    installFakeApp({ machines: [thisComputer, studio], entries: [cate] })
    act(() => root.render(<Sidebar />))
    const row = [...host.querySelectorAll('button')].find((el) => el.textContent === 'Open a folder…')!
    act(() => row.click())
    expect(useUIStore.getState().folderMachine).toBe('paired:abc')
  })

  it('keeps a dragged workspace on its machine', () => {
    render()
    drag(rowOf('api').closest<HTMLElement>('[draggable]')!, 'dragstart')
    drag(rowOf('cate').closest<HTMLElement>('[draggable]')!, 'drop')
    expect(app.machines.reorder).not.toHaveBeenCalled()
  })

  it('its menu shares it, opens its settings, reconnects and forgets it', async () => {
    render({ kind: 'offline', lastSeen: null, retrying: false })
    const pick = async (key: string, label: string) => {
      await act(async () => { heading(key).querySelector<HTMLButtonElement>('[aria-label^="Actions for"]')!.click() })
      const rows = [...document.querySelectorAll<HTMLButtonElement>('[data-context-menu] [role^=menuitem]')]
      const labels = rows.map((row) => row.textContent)
      await act(async () => { rows.find((row) => row.textContent === label)!.click() })
      return labels
    }
    expect(await pick('this', 'Share…')).not.toContain('Forget…')
    expect(useUIStore.getState().shareComputer).toBe('this')
    await pick('paired:abc', 'Settings…')
    expect(useUIStore.getState().overlay).toEqual({ view: 'settings', section: 'agents', machine: 'paired:abc' })
    await pick('paired:abc', 'Reconnect')
    expect(app.machines.connect).toHaveBeenCalledExactlyOnceWith('paired:abc')
    await pick('paired:abc', 'Forget…')
    expect(showMessage).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ message: 'Forget Studio?', detail: expect.stringContaining('Its workspaces stay on it.') }))
    expect(app.machines.forgetMachine).toHaveBeenCalledExactlyOnceWith('paired:abc')
    expect(host.querySelector('[data-machine]')).toBeNull()
  })
})
