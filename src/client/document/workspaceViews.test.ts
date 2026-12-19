import { describe, expect, it, vi } from 'vitest'
import { createMemoryDeviceStore, type DeviceStore } from '@kernel/state/contract'
import { createDocument, type WorkspaceDocument } from '@workspace/document/contract'
import { createClientStateStore } from './clientState'
import { loadWorkspaceViews, WINDOW_LAYOUTS_DOCUMENT, WORKSPACE_VIEWS_DOCUMENT } from './workspaceViews'
import type { WindowLayouts, WindowLayoutStore } from './windowLayout'

describe('remembered workspace views', () => {
  it('restores separate workspaces and canvases across client restarts', async () => {
    const device = createMemoryDeviceStore()
    const views = await loadWorkspaceViews(device)
    const first = createClientStateStore()
    const second = createClientStateStore()
    const stopFirst = views.remember('one', first)
    const stopSecond = views.remember('two', second)
    first.setViewport('canvas', { x: -321, y: 45, zoom: 0.7 })
    first.setViewport('other', { x: 11, y: 22, zoom: 2 })
    second.setViewport('canvas', { x: 123, y: -456, zoom: 1.5 })
    first.focus('temporary-focus')
    stopFirst()
    stopSecond()
    views.dispose()
    const restarted = await loadWorkspaceViews(device)
    expect(createClientStateStore(restarted.viewports('one')).getSnapshot()).toMatchObject({
      focusedPanelId: null,
      viewports: { canvas: { x: -321, y: 45, zoom: 0.7 }, other: { x: 11, y: 22, zoom: 2 } },
    })
    expect(restarted.viewports('two')).toEqual({ canvas: { x: 123, y: -456, zoom: 1.5 } })
    expect(restarted.viewports('new')).toEqual({})
    restarted.dispose()
  })

  it('ignores invalid persisted cameras', async () => {
    const device = createMemoryDeviceStore({ [WORKSPACE_VIEWS_DOCUMENT]: {
      ws: { valid: { x: 10, y: 20, zoom: 1 }, negative: { x: 0, y: 0, zoom: -1 }, missing: {}, text: 'bad', nil: null },
      invalid: null,
    } })
    const views = await loadWorkspaceViews(device)
    expect(views.viewports('ws')).toEqual({ valid: { x: 10, y: 20, zoom: 1 } })
    expect(views.viewports('invalid')).toEqual({})
    views.dispose()
  })

  it.each([undefined, null, [], 'invalid', 42])('starts empty for a malformed or missing document: %s', async (raw) => {
    const device = createMemoryDeviceStore({ [WORKSPACE_VIEWS_DOCUMENT]: raw })
    const views = await loadWorkspaceViews(device)
    expect(views.viewports('ws')).toEqual({})
    views.dispose()
  })

  it('can save a new camera after the initial device read fails', async () => {
    const device = createMemoryDeviceStore()
    vi.spyOn(device, 'get').mockRejectedValueOnce(new Error('read failed'))
    const views = await loadWorkspaceViews(device)
    const state = createClientStateStore(views.viewports('ws'))
    const stop = views.remember('ws', state)
    state.setViewport('c', { x: -10, y: 20, zoom: 0.5 })
    expect(await device.get(WORKSPACE_VIEWS_DOCUMENT)).toEqual({ ws: { c: { x: -10, y: 20, zoom: 0.5 } } })
    stop()
    views.dispose()
  })

  it('preserves cameras saved elsewhere without moving the active camera', async () => {
    const device = createMemoryDeviceStore()
    const views = await loadWorkspaceViews(device)
    const state = createClientStateStore(views.viewports('ws'))
    const stop = views.remember('ws', state)
    device.change(WORKSPACE_VIEWS_DOCUMENT, { ws: { other: { x: 1, y: 2, zoom: 3 } } })
    expect(state.getSnapshot().viewports).toEqual({})
    state.setViewport('active', { x: 4, y: 5, zoom: 1 })
    expect(await device.get(WORKSPACE_VIEWS_DOCUMENT)).toEqual({ ws: {
      other: { x: 1, y: 2, zoom: 3 }, active: { x: 4, y: 5, zoom: 1 },
    } })
    stop()
    views.dispose()
  })

  it('does not write focus changes and stops persisting on detach', async () => {
    const device = createMemoryDeviceStore()
    const write = vi.spyOn(device, 'set')
    const views = await loadWorkspaceViews(device)
    const state = createClientStateStore()
    const stop = views.remember('ws', state)
    state.focus('panel')
    expect(write).not.toHaveBeenCalled()
    state.setViewport('c', { x: 1, y: 2, zoom: 1 })
    expect(write).toHaveBeenCalledTimes(1)
    stop()
    state.setViewport('c', { x: 3, y: 4, zoom: 1 })
    expect(write).toHaveBeenCalledTimes(1)
    views.dispose()
  })
})

/** The part of a window layout store the persistence reads. */
function fakeLayouts(): WindowLayoutStore & { set(next: WindowLayouts): void } {
  let layouts: WindowLayouts = {}
  const listeners = new Set<() => void>()
  return {
    getSnapshot: () => layouts,
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    set(next) {
      layouts = next
      for (const listener of listeners) listener()
    },
  } as WindowLayoutStore & { set(next: WindowLayouts): void }
}

/** A document that is there, with these windows. */
const withWindows = (...ids: string[]) => {
  const doc: WorkspaceDocument = {
    ...createDocument(),
    windows: { ...createDocument().windows, ...Object.fromEntries(ids.map((id) => [id, { id, kind: 'detached' as const, panels: ['x'] }])) },
  }
  return { ready: Promise.resolve(), getSnapshot: () => doc }
}

/** The stores of two desktop windows over one set of device files: a write
 *  lands at once and reaches the other window later. */
function twoWindows(): { stores: [DeviceStore, DeviceStore]; files: ReturnType<typeof createMemoryDeviceStore>; deliver(): void } {
  const files = createMemoryDeviceStore()
  const listeners = [new Set<(value: unknown) => void>(), new Set<(value: unknown) => void>()]
  let queue: (() => void)[] = []
  const store = (self: 0 | 1): DeviceStore => ({
    get: files.get,
    async set(name, value) {
      const sent = JSON.parse(JSON.stringify(value))
      queue.push(() => { for (const listener of listeners[1 - self]) listener(sent) })
      await files.set(name, value)
    },
    subscribe(name, listener) {
      if (name !== WINDOW_LAYOUTS_DOCUMENT) return () => {}
      listeners[self].add(listener)
      return () => { listeners[self].delete(listener) }
    },
  })
  return {
    stores: [store(0), store(1)],
    files,
    deliver() {
      for (let rounds = 0; queue.length > 0; rounds++) {
        if (rounds > 10) throw new Error('the windows keep overwriting each other')
        const now = queue
        queue = []
        for (const send of now) send()
      }
    },
  }
}

describe('remembered window layouts', () => {
  const stack = (id: string, ...panels: string[]) => ({ kind: 'stack' as const, id, panels })

  it('saves the windows this client arranges and keeps those saved elsewhere', async () => {
    const device = createMemoryDeviceStore({ [WINDOW_LAYOUTS_DOCUMENT]: { ws: { w1: stack('d', 'x') } } })
    const views = await loadWorkspaceViews(device)
    expect(views.layouts('ws')).toEqual({ w1: stack('d', 'x') })
    const layouts = fakeLayouts()
    const stop = views.rememberLayouts('ws', layouts, withWindows('w1'))
    device.change(WINDOW_LAYOUTS_DOCUMENT, { ws: { w1: stack('d', 'x', 'y') } })
    layouts.set({ main: stack('s1', 'a') })
    expect(await device.get(WINDOW_LAYOUTS_DOCUMENT)).toEqual({ ws: { w1: stack('d', 'x', 'y'), main: stack('s1', 'a') } })
    layouts.set({ main: null })
    expect(await device.get(WINDOW_LAYOUTS_DOCUMENT)).toEqual({ ws: { w1: stack('d', 'x', 'y') } })
    stop()
    views.dispose()
  })

  it('two windows that save at the same moment both keep their layout', async () => {
    const { stores, files, deliver } = twoWindows()
    const [main, detached] = [fakeLayouts(), fakeLayouts()]
    const views = [await loadWorkspaceViews(stores[0]), await loadWorkspaceViews(stores[1])]
    views[0].rememberLayouts('ws', main, withWindows('w1'))
    views[1].rememberLayouts('ws', detached, withWindows('w1'))
    main.set({ main: stack('s1', 'a', 'b') })
    detached.set({ w1: stack('d', 'x') })
    deliver()
    expect(await files.get(WINDOW_LAYOUTS_DOCUMENT)).toEqual({ ws: { main: stack('s1', 'a', 'b'), w1: stack('d', 'x') } })
    // A panel moves from one to the other: both change at once.
    main.set({ main: stack('s1', 'a') })
    detached.set({ w1: stack('d', 'x', 'b') })
    deliver()
    expect(await files.get(WINDOW_LAYOUTS_DOCUMENT)).toEqual({ ws: { main: stack('s1', 'a'), w1: stack('d', 'x', 'b') } })
    for (const v of views) v.dispose()
  })

  it('two app windows that arrange the same window differently do not answer each other forever', async () => {
    const { stores, deliver } = twoWindows()
    const [first, second] = [fakeLayouts(), fakeLayouts()]
    const views = [await loadWorkspaceViews(stores[0]), await loadWorkspaceViews(stores[1])]
    views[0].rememberLayouts('ws', first, withWindows())
    views[1].rememberLayouts('ws', second, withWindows())
    first.set({ main: stack('s1', 'a', 'b') })
    second.set({ main: stack('s1', 'b', 'a') })
    deliver()
    first.set({ main: stack('s1', 'a') })
    deliver()
    expect(first.getSnapshot()).toEqual({ main: stack('s1', 'a') })
    expect(second.getSnapshot()).toEqual({ main: stack('s1', 'b', 'a') })
    for (const v of views) v.dispose()
  })

  it('drops the layouts of windows that went while this client was away', async () => {
    const device = createMemoryDeviceStore({ [WINDOW_LAYOUTS_DOCUMENT]: {
      ws: { main: stack('s1', 'a'), w1: stack('d', 'x'), gone: stack('g', 'y') },
      other: { w9: stack('o', 'z') },
    } })
    const views = await loadWorkspaceViews(device)
    let arrive!: () => void
    const ready = new Promise<void>((resolve) => { arrive = resolve })
    const stop = views.rememberLayouts('ws', fakeLayouts(), { ...withWindows('w1'), ready })
    await Promise.resolve()
    expect(Object.keys(views.layouts('ws'))).toEqual(['main', 'w1', 'gone'])
    arrive()
    await vi.waitFor(async () => expect(await device.get(WINDOW_LAYOUTS_DOCUMENT)).toEqual({
      ws: { main: stack('s1', 'a'), w1: stack('d', 'x') }, other: { w9: stack('o', 'z') },
    }))
    stop()
    views.dispose()
  })

  it('drops malformed layouts', async () => {
    const device = createMemoryDeviceStore({ [WINDOW_LAYOUTS_DOCUMENT]: {
      ws: {
        ok: stack('s', 'a'),
        empty: stack('s'),
        twice: stack('s', 'a', 'a'),
        ids: { kind: 'split', id: 'h', direction: 'horizontal', ratios: [0.5, 0.5], children: [stack('s', 'a'), stack('s', 'b')] },
        text: 'bad',
      },
      broken: 'bad',
    } })
    const views = await loadWorkspaceViews(device)
    expect(views.layouts('ws')).toEqual({ ok: stack('s', 'a') })
    expect(views.layouts('broken')).toEqual({})
    views.dispose()
  })
})
