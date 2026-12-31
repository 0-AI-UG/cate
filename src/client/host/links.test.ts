import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest'
import { setWorkspaceResolver } from '@kernel/rpc/client'
import type { WorkspaceProxy } from '@kernel/rpc/contract'
import { MAIN_WINDOW, placementOf } from '@workspace/document/contract'
import { installMockClientUi } from '../../test/clientUi'
import { add, attachTestWorkspace, buildDocument, testPanelDefinitions, type TestWorkspace } from '../../test/clientWorkspace'
import { createPanel } from './createPanel'
import { registerPanelDefinitions } from './definitions'
import { installLinkSettings, openClickedLink, openLink } from './links'
import { installCanvasTargetPicker, type CanvasTargetRequest } from './panelTargetPicker'

beforeAll(() => registerPanelDefinitions(testPanelDefinitions().map((definition) => definition.type === 'editor'
  ? { ...definition, fields: (options) => ({ filePath: options.filePath }), checkoutPath: (record) => record.fields.filePath as string | undefined }
  : definition)))

const main = { windowId: MAIN_WINDOW }
const rect = { origin: { x: 0, y: 0 }, size: { width: 400, height: 300 } }

/** A terminal docked in the main window, and one on a docked canvas. */
const fixture = () => buildDocument([
  add('t1', { to: 'window', ...main }, 'terminal'),
  add('cv', { to: 'window', ...main }, 'canvas', { canvasId: 'C' }),
  add('t2', { to: 'canvas', canvasId: 'C', nodeId: 'N1', stackId: 'ns1', rect }),
  add('e1', { to: 'window', ...main }, 'editor', { fields: { filePath: '/repo/open.ts' } }),
])

let ws: TestWorkspace | null = null
const ops = vi.fn(async () => undefined)
/** The workspace's links: `/repo/link.ts` is another name of `/repo/open.ts`. */
const realPaths = vi.fn(async ({ paths }: { paths: string[] }) => paths.map((path) => path === '/repo/link.ts' ? '/repo/open.ts' : path))
afterEach(() => {
  ws?.detach()
  ws = null
  installCanvasTargetPicker(null)
  installLinkSettings(null)
  setWorkspaceResolver(null)
  ops.mockClear()
})

function attach(): TestWorkspace {
  ws = attachTestWorkspace('w', fixture(), undefined, { layouts: { [MAIN_WINDOW]: { kind: 'stack', id: 's1', panels: ['t1', 'cv', 'e1'] } } })
  setWorkspaceResolver(() => ({ session: { op: ops }, file: { realPaths } }) as unknown as WorkspaceProxy)
  return ws
}

const newOf = (w: TestWorkspace, type: string) => Object.values(w.confirmed().panels).filter((panel) => panel.type === type)

describe('openLink', () => {
  it('opens a web URL in a panel placed from the panel it was clicked in', async () => {
    const w = attach()
    const opened = await openLink('w', { kind: 'url', url: 'https://example.com' }, { from: 't1' })
    const [browser] = newOf(w, 'browser')
    expect(opened).toBe(browser.id)
    expect(w.layouts.stackOf(browser.id)).toBe('s1')
  })

  it('places from a source on a canvas through the canvas picker, on that canvas', async () => {
    const w = attach()
    const requests: CanvasTargetRequest[] = []
    installCanvasTargetPicker({
      pick: async (request) => {
        requests.push(request)
        return { kind: 'new', point: { x: 500, y: 0 }, size: { width: 300, height: 200 } }
      },
    })
    await openLink('w', { kind: 'url', url: 'https://example.com' }, { from: 't2' })
    expect(requests).toMatchObject([{ canvasId: 'C', sourcePanelId: 't2', panelType: 'browser' }])
    const [browser] = newOf(w, 'browser')
    expect(placementOf(w.confirmed(), browser.id)).toMatchObject({ kind: 'node', dock: { canvasId: 'C' } })
  })

  it('sends a web URL to the system browser when asked, but never a loopback URL', async () => {
    const ui = installMockClientUi()
    const w = attach()
    expect(await openLink('w', { kind: 'url', url: 'https://example.com/x' }, { from: 't1', external: true })).toBe('external')
    expect(ui.openExternal).toHaveBeenCalledWith('https://example.com/x')
    expect(newOf(w, 'browser')).toEqual([])
    await openLink('w', { kind: 'url', url: 'http://localhost:3000/' }, { from: 't1', external: true })
    expect(ui.openExternal).toHaveBeenCalledTimes(1)
    expect(newOf(w, 'browser')).toHaveLength(1)
  })

  it('opens a file in a new editor placed from the source, at its line', async () => {
    const w = attach()
    await openLink('w', { kind: 'file', path: '/repo/a.ts', line: 12, column: 5 }, { from: 't1' })
    const editor = newOf(w, 'editor').find((panel) => panel.fields.filePath === '/repo/a.ts')!
    expect(w.layouts.stackOf(editor.id)).toBe('s1')
    expect(ops).toHaveBeenCalledWith({ panelId: editor.id, op: { kind: 'openFile', path: '/repo/a.ts', line: 12, column: 5 } })
  })

  it('places a new panel where `place` says, without asking', async () => {
    const w = attach()
    const place = vi.fn(() => 'placed')
    expect(await openLink('w', { kind: 'file', path: '/repo/b.ts', line: 2 }, { place })).toBe('placed')
    expect(place).toHaveBeenCalledWith('editor', { filePath: '/repo/b.ts' })
    expect(newOf(w, 'editor')).toHaveLength(1)
    expect(ops).toHaveBeenCalledWith({ panelId: 'placed', op: { kind: 'openFile', path: '/repo/b.ts', line: 2, column: 1 } })
  })

  it('reuses the panel already showing a file, comparing paths as paths', async () => {
    const w = attach()
    expect(await openLink('w', { kind: 'file', path: '/repo/open.ts/', line: 3 }, { from: 't2' })).toBe('e1')
    expect(newOf(w, 'editor')).toHaveLength(1)
    expect(ops).toHaveBeenCalledWith({ panelId: 'e1', op: { kind: 'openFile', path: '/repo/open.ts', line: 3, column: 1 } })
    expect(w.state.getSnapshot().activeTabs.s1).toBe('e1')
  })

  it('reuses the panel showing a file under another name, keeping the name it has', async () => {
    const w = attach()
    expect(await openLink('w', { kind: 'file', path: '/repo/link.ts', line: 4 }, { from: 't2' })).toBe('e1')
    expect(newOf(w, 'editor')).toHaveLength(1)
    expect(ops).toHaveBeenCalledWith({ panelId: 'e1', op: { kind: 'openFile', path: '/repo/open.ts', line: 4, column: 1 } })
  })

  it('opens a file once however fast it is clicked, and without the runtime\'s answer', async () => {
    const w = attach()
    const link = { kind: 'file', path: '/repo/new.ts' } as const
    const place = (type: string, options: Record<string, unknown>) => createPanel('w', type, options)
    const [first, second] = await Promise.all([openLink('w', link, { place }), openLink('w', link, { place })])
    expect(second).toBe(first)
    realPaths.mockRejectedValueOnce(new Error('gone'))
    await openLink('w', { kind: 'file', path: '/repo/other.ts' }, { from: 't1' })
    expect(newOf(w, 'editor')).toHaveLength(3)
  })
})

describe('openClickedLink', () => {
  const url = { kind: 'url', url: 'https://example.com' } as const
  const memorySettings = () => {
    let value: 'ask' | 'cate' | 'external' = 'ask'
    return { get: () => value, set: (_key: 'linkOpenTarget', next: typeof value) => { value = next } }
  }

  it('asks where a web link opens the first time and remembers the answer', async () => {
    const settings = memorySettings()
    installLinkSettings(settings)
    const ui = installMockClientUi({ promptLinkOpen: vi.fn(async () => 'external' as const) })
    const w = attach()
    await openClickedLink('w', url, { from: 't1' })
    await openClickedLink('w', url, { from: 't1' })
    expect(ui.promptLinkOpen).toHaveBeenCalledTimes(1)
    expect(settings.get()).toBe('external')
    expect(ui.openExternal).toHaveBeenCalledTimes(2)
    expect(newOf(w, 'browser')).toEqual([])
  })

  it('opens in a panel when the setting says Cate', async () => {
    installLinkSettings({ get: () => 'cate', set: () => {} })
    const ui = installMockClientUi()
    const w = attach()
    await openClickedLink('w', url, { from: 't1' })
    expect(ui.openExternal).not.toHaveBeenCalled()
    expect(newOf(w, 'browser')).toHaveLength(1)
  })

  it('opens nothing when the person cancels, and never asks for loopback, files or Shift', async () => {
    const settings = memorySettings()
    installLinkSettings(settings)
    const ui = installMockClientUi({ promptLinkOpen: vi.fn(async () => 'cancel' as const) })
    const w = attach()
    expect(await openClickedLink('w', url, { from: 't1' })).toBeNull()
    expect(newOf(w, 'browser')).toEqual([])
    await openClickedLink('w', { kind: 'url', url: 'http://localhost:3000' }, { from: 't1' })
    await openClickedLink('w', { kind: 'file', path: '/repo/a.ts' }, { from: 't1' })
    await openClickedLink('w', url, { from: 't1', external: true })
    expect(ui.promptLinkOpen).toHaveBeenCalledTimes(1)
    expect(ui.openExternal).toHaveBeenCalledTimes(1)
    expect(newOf(w, 'browser')).toHaveLength(1)
    expect(settings.get()).toBe('ask')
  })
})
