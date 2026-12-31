import React, { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import { MAIN_WINDOW, dockOf, dockPanels, findSplit, type DockNode } from '@workspace/document/contract'
import type { WorkspaceProxy } from '@kernel/rpc/contract'
import { setWorkspaceResolver } from '@kernel/rpc/client'
import { installMockClientUi } from '../../../../../../test/clientUi'
import { createClientIdentity, installClientIdentity } from '@client/connections'
import { registerPanelDefinitions, requestPanelRename } from '@client/host'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { fakeWork, add, attachTestWorkspace, buildDocument, testPanelDefinitions, type TestWorkspace } from '../../../../../../test/clientWorkspace'
import { MainWindowView } from '../windows/WindowView'
import { DockView } from './DockView'
import { registerBuiltinActions } from '../../../app/actions/builtin'
import { registerDockActions } from './actions'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

// The terminal as it is: created in a checkout, and in the one its folder is in.
const registerDefinitions = () => registerPanelDefinitions(testPanelDefinitions().map((definition) => definition.type === 'terminal'
  ? { ...definition, creation: { order: 1, inWorktree: true }, checkoutPath: (record) => record.fields.cwd as string | undefined }
  : definition))
beforeAll(registerDefinitions)

const main = { windowId: MAIN_WINDOW }
let ws: TestWorkspace
let container: HTMLDivElement
let root: Root

function fixture() {
  return buildDocument([
    add('p1', { to: 'window', ...main }),
    add('p2', { to: 'window', ...main }),
    add('p3', { to: 'window', ...main }),
  ])
}

/** This client's layout of the main window: s1(p1, p2) | s2(p3). */
const LAYOUT: DockNode = {
  kind: 'split', id: 'sp', direction: 'horizontal', ratios: [0.5, 0.5],
  children: [{ kind: 'stack', id: 's1', panels: ['p1', 'p2'] }, { kind: 'stack', id: 's2', panels: ['p3'] }],
}

beforeEach(() => {
  installClientIdentity(createClientIdentity({ device: { name: 'd', publicKey: 'FP' }, features: [] }))
  ws = attachTestWorkspace('w', fixture(), undefined, { layouts: { [MAIN_WINDOW]: LAYOUT } })
  container = document.createElement('div')
  document.body.append(container)
  root = createRoot(container)
})

afterEach(() => {
  act(() => root.unmount())
  container.remove()
  ws.detach()
  installClientIdentity(null)
})

const renderDock = () => act(() => { root.render(<DockView workspaceId="w" dock={main} renderPanel={(id) => <div data-view={id}>{id}</div>} />) })
const tab = (id: string) => container.querySelector<HTMLElement>(`[data-tab-panel-id="${id}"]`)!
const stack = (id: string) => container.querySelector<HTMLElement>(`[data-dock-stack-id="${id}"]`)!
const click = (el: Element) => act(() => { el.dispatchEvent(new MouseEvent('click', { bubbles: true })) })

describe('DockView', () => {
  it('tints existing primary tabs when a second worktree becomes ready', async () => {
    registerPanelDefinitions(PANEL_DEFINITIONS.filter((definition) => definition.type === 'terminal'))
    const runtime = { workspace: { info: async () => ({ root: '/repo' }) } } as unknown as WorkspaceProxy
    const uninstall = setWorkspaceResolver(() => runtime)
    try {
      const primary = { id: 'primary', path: '/repo', color: '#123456', status: 'ready' } as const
      const second = { id: 'second', path: '/x', color: '#abcdef', status: 'ready' } as const
      act(() => ws.remote({ kind: 'setWorktree', worktree: primary }))
      renderDock()
      expect(tab('p1').style.backgroundColor).toBe('')

      act(() => ws.remote({ kind: 'setWorktree', worktree: { ...second, status: 'creating' } }))
      expect(tab('p1').style.backgroundColor).toBe('')
      await act(async () => ws.remote({ kind: 'setWorktree', worktree: second }))
      expect(tab('p1').style.backgroundColor).toMatch(/#123456|rgb\(18, 52, 86\)/)
      expect(ws.confirmed().panels.p1.worktreeId).toBeUndefined()

      act(() => ws.remote(add('new-primary', { to: 'window', ...main }, 'terminal', { worktreeId: primary.id })))
      expect(tab('new-primary').style.backgroundColor).toMatch(/#123456|rgb\(18, 52, 86\)/)
      act(() => ws.remote({ kind: 'updatePanel', id: 'p2', patch: { worktreeId: second.id } }))
      expect(tab('p2').style.backgroundColor).toMatch(/#abcdef|rgb\(171, 205, 239\)/)
    } finally {
      act(uninstall)
      registerDefinitions()
    }
  })

  it('draws the window tree; the first tab shows until another is chosen (client state)', () => {
    renderDock()
    expect(stack('s1').querySelectorAll('[data-tab-panel-id]')).toHaveLength(2)
    expect(container.querySelector('[data-view="p1"]')).not.toBeNull()
    expect(container.querySelector('[data-view="p2"]')).toBeNull()
    const seq = ws.document.seq
    click(tab('p2'))
    expect(container.querySelector('[data-view="p2"]')).not.toBeNull()
    expect(ws.state.getSnapshot()).toMatchObject({ activeTabs: { s1: 'p2' }, focusedPanelId: 'p2' })
    // Selecting a tab sends nothing.
    expect(ws.document.seq).toBe(seq)
  })

  it('the close button asks about its work, then removes the panel', async () => {
    const work = fakeWork(['p2'])
    const ask = vi.spyOn(work, 'ask')
    renderDock()
    const close = tab('p2').querySelector('span.cursor-pointer')!
    await act(async () => { close.dispatchEvent(new MouseEvent('click', { bubbles: true })) })
    expect(ask).toHaveBeenCalled()
    expect(ws.confirmed().panels.p2).toBeUndefined()
    work.stop()
  })

  it('the tab bar menu adds a tab of the picked type to this stack', async () => {
    installMockClientUi({ showContextMenu: vi.fn().mockResolvedValue('new:editor') })
    renderDock()
    const bar = stack('s2').querySelector<HTMLElement>('.dock-tab-bar')!
    await act(async () => { bar.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })) })
    const created = ws.confirmed().windows.main.panels.filter((id) => ws.confirmed().panels[id].type === 'editor')
    expect(created).toHaveLength(1)
    expect(dockPanels(findSplit(ws.layouts.layoutOf(MAIN_WINDOW), 'sp')!.children[1])).toEqual(['p3', created[0]])
    expect(ws.state.getSnapshot().activeTabs.s2).toBe(created[0])
  })

  it('an empty main window offers the panel types, and a pick opens its first tab', async () => {
    act(() => ws.remote({ kind: 'removePanels', ids: ['p1', 'p2', 'p3'] }))
    act(() => { root.render(<MainWindowView workspaceId="w" />) })
    const rows = [...container.querySelectorAll<HTMLElement>('[role="group"][aria-label="Open a surface"] button')]
    const terminal = rows.find((row) => row.textContent?.startsWith('Terminal'))!
    await act(async () => terminal.click())
    expect(Object.values(ws.confirmed().panels).map((panel) => panel.type)).toEqual(['terminal'])
    expect(container.querySelectorAll('[data-tab-panel-id]')).toHaveLength(1)
    expect(container.querySelector('[aria-label="Open a surface"]')).toBeNull()
  })

  it('an empty main window with several worktrees opens a pick at once, without asking which', async () => {
    const menu = vi.fn().mockResolvedValue(null)
    installMockClientUi({ showContextMenu: menu })
    act(() => {
      ws.remote({ kind: 'removePanels', ids: ['p1', 'p2', 'p3'] })
      ws.remote({ kind: 'setWorktree', worktree: { id: 'old', path: '/old', color: 'green', status: 'ready' } })
      ws.remote({ kind: 'setWorktree', worktree: { id: 'new', path: '/new', color: 'cyan', status: 'ready' } })
    })
    act(() => { root.render(<MainWindowView workspaceId="w" />) })
    const rows = [...container.querySelectorAll<HTMLElement>('[role="group"][aria-label="Open a surface"] button')]
    await act(async () => rows.find((row) => row.textContent?.startsWith('Terminal'))!.click())
    expect(menu).not.toHaveBeenCalled()
    expect(Object.values(ws.confirmed().panels).map((panel) => panel.type)).toEqual(['terminal'])
  })

  it('the new-tab button opens the surface picker as a tab of this stack', () => {
    renderDock()
    click(stack('s2').querySelector('[aria-label="New Tab"]')!)
    const created = Object.values(ws.confirmed().panels).filter((panel) => panel.type === 'surface')
    expect(created).toHaveLength(1)
    expect(ws.layouts.stackOf(created[0].id)).toBe('s2')
    expect(ws.state.getSnapshot().activeTabs.s2).toBe(created[0].id)
  })

  it('a canvas shows behind its tab bar, also in a split with several tabs; other panels get a filled bar', () => {
    act(() => ws.remote(add('cv', { to: 'window', ...main }, 'canvas', { canvasId: 'C' })))
    act(() => {
      ws.layouts.place(MAIN_WINDOW, 'cv', { to: 'stack', stackId: 's1' })
      ws.state.setActiveTab('s1', 'cv')
    })
    renderDock()
    const fill = (id: string) => stack(id).querySelector<HTMLElement>('.dock-tab-bar')!.style.backgroundColor
    expect(container.querySelector('[data-view="cv"]')).not.toBeNull()
    expect(stack('s1').querySelectorAll('[data-tab-panel-id]')).toHaveLength(3)
    expect(fill('s1')).toBe('')
    expect(fill('s2')).not.toBe('')
    click(tab('p1'))
    expect(fill('s1')).not.toBe('')
  })

  it('a tab menu is the panel menu: Move into New Window only with `windows`, and it detaches', async () => {
    const stops = [registerBuiltinActions(), registerDockActions()]
    try {
      const menu = vi.fn().mockResolvedValue(null)
      installMockClientUi({ showContextMenu: menu })
      renderDock()
      const ids = () => menu.mock.calls.at(-1)![0].map((item: { id?: string }) => item.id)
      await act(async () => { tab('p2').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })) })
      expect(ids()).toEqual(expect.arrayContaining(['renamePanel', 'closePanel', 'closeOtherTabs']))
      expect(ids()).not.toContain('moveIntoNewWindow')
      expect(ids()).not.toContain('moveIntoDock')
      installClientIdentity(createClientIdentity({ device: { name: 'd', publicKey: 'FP' }, features: ['windows'] }))
      menu.mockResolvedValue('moveIntoNewWindow')
      await act(async () => { tab('p2').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })) })
      expect(ids()).toContain('moveIntoNewWindow')
      const detached = Object.values(ws.confirmed().windows).find((w) => w.kind === 'detached')
      expect(detached?.panels).toEqual(['p2'])
    } finally {
      for (const stop of stops) stop()
    }
  })

  it('Close Other Tabs asks once before closing several panels', async () => {
    const stop = registerDockActions()
    const confirm = vi.fn().mockResolvedValue(false)
    installMockClientUi({ showContextMenu: vi.fn().mockResolvedValue('closeOtherTabs'), confirm })
    act(() => ws.remote({ kind: 'addPanel', record: { id: 'p4', type: 'terminal', title: '', fields: {} }, at: { to: 'window', ...main, after: 'p2' } }))
    renderDock()
    await act(async () => { tab('p2').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })) })
    expect(confirm).toHaveBeenCalledWith('Close 2 panels?')
    expect(ws.confirmed().panels.p1).toBeDefined()
    stop()
  })

  it('Close All Tabs closes the whole stack from the tab bar, and no other stack', async () => {
    const stop = registerDockActions()
    const menu = vi.fn().mockResolvedValue('closeAllTabs')
    installMockClientUi({ showContextMenu: menu, confirm: vi.fn().mockResolvedValue(true) })
    renderDock()
    const bar = stack('s1').querySelector<HTMLElement>('.dock-tab-bar')!
    await act(async () => { bar.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })) })
    expect(menu.mock.calls[0][0]).toContainEqual(expect.objectContaining({ id: 'closeAllTabs', label: 'Close All Tabs' }))
    expect(Object.keys(ws.confirmed().panels)).toEqual(['p3'])
    stop()
  })

  it('maximize shows the stack alone for this client only; restore brings the split back', () => {
    renderDock()
    const before = ws.confirmed()
    click(stack('s1').querySelector('[aria-label="Maximize"]')!)
    expect(ws.state.getSnapshot().maximizedStacks[MAIN_WINDOW]).toBe('s1')
    expect(container.querySelectorAll('[data-dock-stack-id]')).toHaveLength(1)
    expect(container.querySelectorAll('[data-dock-pane]')).toHaveLength(0)
    expect(ws.confirmed()).toBe(before)
    click(stack('s1').querySelector('[aria-label="Restore"]')!)
    expect(container.querySelectorAll('[data-dock-stack-id]')).toHaveLength(2)
    expect(ws.state.getSnapshot().maximizedStacks[MAIN_WINDOW]).toBeUndefined()
    expect(ws.confirmed()).toBe(before)
  })

  it('a maximize outlasts other changes, and the hidden stacks keep their views', () => {
    renderDock()
    const hidden = container.querySelector('[data-view="p3"]')!
    click(stack('s1').querySelector('[aria-label="Maximize"]')!)
    expect(container.querySelector('[data-view="p3"]')).toBeNull()
    act(() => ws.remote({ kind: 'updatePanel', id: 'p3', patch: { title: 'Renamed' } }))
    act(() => ws.remote({ kind: 'removePanels', ids: ['p2'] }))
    expect(container.querySelectorAll('[data-dock-stack-id]')).toHaveLength(1)
    click(stack('s1').querySelector('[aria-label="Restore"]')!)
    expect(container.querySelector('[data-view="p3"]')).toBe(hidden)
  })

  it('offers no maximize in a window with one stack', () => {
    renderDock()
    expect(container.querySelector('[aria-label="Maximize"]')).not.toBeNull()
    act(() => ws.remote({ kind: 'removePanels', ids: ['p3'] }))
    expect(stack('s1')).not.toBeNull()
    expect(container.querySelector('[aria-label="Maximize"]')).toBeNull()
  })

  it('a maximized stack that another client removes shows the layout as it is', () => {
    renderDock()
    act(() => ws.state.setMaximizedStack(MAIN_WINDOW, 's1'))
    expect(container.querySelectorAll('[data-dock-stack-id]')).toHaveLength(1)
    act(() => ws.remote({ kind: 'removePanels', ids: ['p1', 'p2'] }))
    expect(container.querySelectorAll('[data-dock-stack-id]')).toHaveLength(1)
    expect(stack('s2')).not.toBeNull()
    expect(container.querySelectorAll('[aria-label="Restore"]')).toHaveLength(0)
  })

  it('a divider drag redraws locally and sets this client\'s layout ratios at the end, no document op', () => {
    renderDock()
    const handle = container.querySelector<HTMLElement>('[role="separator"][aria-orientation="vertical"]')!
    const panes = Array.from(container.querySelectorAll<HTMLElement>('[data-dock-pane]')).filter((p) => p.dataset.dockPane === 's1' || p.dataset.dockPane === 's2')
    const parent = panes[0].parentElement as HTMLElement
    Object.defineProperty(parent, 'offsetWidth', { value: 1001, configurable: true })
    for (const pane of panes) Object.defineProperty(pane, 'offsetWidth', { value: 500, configurable: true })
    const seq = ws.document.seq
    act(() => { handle.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, clientX: 500 })) })
    act(() => { document.dispatchEvent(new PointerEvent('pointermove', { clientX: 400 })) })
    expect(ws.document.seq).toBe(seq)
    expect(panes[0].style.width).toContain('0.4')
    act(() => { document.dispatchEvent(new PointerEvent('pointerup')) })
    expect(ws.document.seq).toBe(seq)
    const ratios = findSplit(ws.layouts.layoutOf(MAIN_WINDOW), 'sp')!.ratios
    expect(ratios[0]).toBeCloseTo(0.4, 2)
    expect(ratios[0] + ratios[1]).toBeCloseTo(1, 5)
  })

  it("a new tab in a bound area starts in the area's worktree, not the active tab's", () => {
    const node = { canvasId: 'c', nodeId: 'n' }
    const rect = { origin: { x: 0, y: 0 }, size: { width: 800, height: 400 } }
    act(() => {
      ws.remote({ kind: 'setWorktree', worktree: { id: 'old', path: '/old', color: 'green', status: 'ready' } })
      ws.remote({ kind: 'setWorktree', worktree: { id: 'new', path: '/new', color: 'cyan', status: 'ready' } })
      ws.remote(add('cv', { to: 'window', ...main }, 'canvas', { canvasId: 'c' }))
      ws.remote(add('n1', { to: 'canvas', canvasId: 'c', nodeId: 'n', stackId: 'ns1', rect }, 'terminal', { worktreeId: 'old' }))
      ws.remote({ kind: 'addArea', canvasId: 'c', area: { id: 'a', rect, title: 'API', worktreeId: 'new' } })
    })
    act(() => { root.render(<DockView workspaceId="w" dock={node} renderPanel={(id) => <div>{id}</div>} />) })
    click(stack('ns1').querySelector('[aria-label="New Tab"]')!)
    expect(Object.values(ws.confirmed().panels).find((panel) => panel.type === 'surface')!.worktreeId).toBe('new')
  })

  it("the tab bar menu in a bound area starts a plain pick in the area's worktree", async () => {
    const menu = vi.fn().mockResolvedValue('new:terminal')
    installMockClientUi({ showContextMenu: menu })
    const node = { canvasId: 'c', nodeId: 'n' }
    const rect = { origin: { x: 0, y: 0 }, size: { width: 800, height: 400 } }
    act(() => {
      ws.remote({ kind: 'setWorktree', worktree: { id: 'old', path: '/old', color: 'green', status: 'ready' } })
      ws.remote({ kind: 'setWorktree', worktree: { id: 'new', path: '/new', color: 'cyan', status: 'ready' } })
      ws.remote(add('cv', { to: 'window', ...main }, 'canvas', { canvasId: 'c' }))
      ws.remote(add('n1', { to: 'canvas', canvasId: 'c', nodeId: 'n', stackId: 'ns1', rect }, 'terminal', { worktreeId: 'old' }))
      ws.remote({ kind: 'addArea', canvasId: 'c', area: { id: 'a', rect, title: 'API', worktreeId: 'new' } })
    })
    act(() => { root.render(<DockView workspaceId="w" dock={node} renderPanel={(id) => <div>{id}</div>} />) })
    const before = new Set(Object.keys(ws.confirmed().panels))
    const bar = stack('ns1').querySelector<HTMLElement>('.dock-tab-bar')!
    await act(async () => { bar.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })) })
    expect(menu.mock.calls[0][0][0].submenu.map((item: { label: string }) => item.label)).toEqual(expect.arrayContaining(['Terminal', 'Terminal in']))
    expect(Object.values(ws.confirmed().panels).find((panel) => !before.has(panel.id))).toMatchObject({ type: 'terminal', worktreeId: 'new' })
  })

  it("a new tab starts in the worktree the active tab's folder is in", () => {
    act(() => {
      ws.remote({ kind: 'setWorktree', worktree: { id: 'new', path: '/new', color: 'cyan', status: 'ready' } })
      ws.remote(add('p4', { to: 'window', ...main }, 'terminal', { fields: { cwd: '/new/src' } }))
      ws.layouts.place(MAIN_WINDOW, 'p4', { to: 'stack', stackId: 's2' })
      ws.state.setActiveTab('s2', 'p4')
    })
    renderDock()
    click(stack('s2').querySelector('[aria-label="New Tab"]')!)
    expect(Object.values(ws.confirmed().panels).find((panel) => panel.type === 'surface')!.worktreeId).toBe('new')
  })

  it('a divider drag in a canvas node changes the split for everyone, once, when it ends', () => {
    const node = { canvasId: 'c', nodeId: 'n' }
    act(() => {
      ws.remote(add('cv', { to: 'window', ...main }, 'canvas', { canvasId: 'c' }))
      ws.remote(add('n1', { to: 'canvas', canvasId: 'c', nodeId: 'n', stackId: 'ns1', rect: { origin: { x: 0, y: 0 }, size: { width: 800, height: 400 } } }))
      ws.remote(add('n2', { to: 'split', dock: node, beside: 'ns1', side: 'right', splitId: 'nsp', stackId: 'ns2' }))
    })
    act(() => { root.render(<DockView workspaceId="w" dock={node} renderPanel={(id) => <div>{id}</div>} />) })
    const panes = ['ns1', 'ns2'].map((id) => container.querySelector<HTMLElement>(`[data-dock-pane="${id}"]`)!)
    Object.defineProperty(panes[0].parentElement, 'offsetWidth', { value: 1001, configurable: true })
    for (const pane of panes) Object.defineProperty(pane, 'offsetWidth', { value: 500, configurable: true })
    const seq = ws.document.seq
    act(() => { container.querySelector('[role="separator"]')!.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, clientX: 500 })) })
    act(() => { document.dispatchEvent(new PointerEvent('pointermove', { clientX: 400 })) })
    expect(ws.document.seq).toBe(seq)
    act(() => { document.dispatchEvent(new PointerEvent('pointerup')) })
    expect(ws.document.seq).toBe(seq + 1)
    const { ratios } = findSplit(dockOf(ws.confirmed(), node)!, 'nsp')!
    expect(ratios[0]).toBeCloseTo(0.4, 2)
    expect(ws.layouts.layoutOf(MAIN_WINDOW)).toMatchObject({ id: 'sp', ratios: [0.5, 0.5] })
  })

  it('a lone stack in a canvas node takes the node size, so only its panel scrolls; split panes keep their minimums', () => {
    const node = { canvasId: 'c', nodeId: 'n' }
    act(() => {
      ws.remote(add('cv', { to: 'window', ...main }, 'canvas', { canvasId: 'c' }))
      ws.remote(add('n1', { to: 'canvas', canvasId: 'c', nodeId: 'n', stackId: 'ns1', rect: { origin: { x: 0, y: 0 }, size: { width: 320, height: 200 } } }))
    })
    act(() => { root.render(<DockView workspaceId="w" dock={node} renderPanel={(id) => <div>{id}</div>} />) })
    const content = () => container.querySelector<HTMLElement>('[data-dock-viewport]')!.firstElementChild as HTMLElement
    const pane = () => container.querySelector<HTMLElement>('[data-dock-pane="ns1"]')!
    expect([content().style.minHeight, pane().style.minHeight]).toEqual(['', ''])

    act(() => ws.remote(add('n2', { to: 'split', dock: node, beside: 'ns1', side: 'right', splitId: 'nsp', stackId: 'ns2' })))
    expect([content().style.minHeight, pane().style.minHeight]).toEqual(['220px', '220px'])
  })

  it('rename: a request opens the input, Enter sends updatePanel', () => {
    renderDock()
    act(() => requestPanelRename('w', 'p1'))
    const input = tab('p1').querySelector('input')!
    act(() => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
      setter.call(input, 'Build')
      input.dispatchEvent(new Event('input', { bubbles: true }))
    })
    act(() => { input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })) })
    expect(ws.confirmed().panels.p1.title).toBe('Build')
  })
})
