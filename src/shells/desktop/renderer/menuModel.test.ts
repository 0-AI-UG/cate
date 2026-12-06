import { afterEach, describe, expect, it } from 'vitest'
import { storedShortcut } from '@kernel/interaction/contract'
import { registerActions, registerPanelDefinitions } from '@client/host'
import type { AnyPanelDefinition } from '@panels/framework/contract'
import { setShortcutRecording } from '../ui/kernel/interaction'
import { buildMenuModel } from './menuModel'

const stops: (() => void)[] = []
afterEach(() => { for (const stop of stops.splice(0)) stop() })

const run = { run: () => {} }

describe('menu model', () => {
  it('places actions in their menu group, ordered, with roles and separators from the skeleton', () => {
    stops.push(registerActions({
      redo: { title: 'Redo', key: storedShortcut('z', { command: true, shift: true }), menu: { bar: 'edit', group: 'history', order: 1 }, keys: { yieldToText: true } },
      undo: { title: 'Undo', key: storedShortcut('z', { command: true }), menu: { bar: 'edit', group: 'history', order: 0 }, keys: { yieldToText: true } },
      find: { title: 'Find', menu: { bar: 'edit', group: 'find' } },
    }, { redo: run, undo: run, find: run }))
    const edit = buildMenuModel().bar.find((menu) => menu.id === 'edit')!
    expect(edit.items.map((item) => (item.type === 'action' ? item.action : item.type === 'role' ? item.role : item.type))).toEqual([
      'undo', 'redo', 'separator', 'cut', 'copy', 'paste', 'pasteAndMatchStyle', 'delete', 'selectAll', 'separator', 'find',
    ])
    expect(edit.items[0]).toMatchObject({ label: 'Undo', shortcut: storedShortcut('z', { command: true }), registerShortcut: false })
  })

  it('gathers items naming a submenu, and drops empty menus', () => {
    stops.push(registerActions({
      'panel.browser.reload': { title: 'Reload', menu: { bar: 'panel', group: 'browser', submenu: 'Browser' } },
      'panel.browser.back': { title: 'Back', menu: { bar: 'panel', group: 'browser', submenu: 'Browser' } },
    }, { 'panel.browser.reload': run, 'panel.browser.back': run }))
    const model = buildMenuModel()
    expect(model.bar.find((menu) => menu.id === 'panel')!.items).toEqual([
      { type: 'submenu', label: 'Browser', items: [
        { type: 'action', action: 'panel.browser.reload', label: 'Reload', registerShortcut: true },
        { type: 'action', action: 'panel.browser.back', label: 'Back', registerShortcut: true },
      ] },
    ])
    expect(model.bar.find((menu) => menu.id === 'go')).toBeUndefined()
  })

  it('lists unplaced keys and aliases as hidden, guest keys apart, and skips what the client cannot run', () => {
    const k = storedShortcut('k', { command: true })
    const p = storedShortcut('p', { command: true })
    stops.push(registerActions({
      palette: { title: 'Palette', key: k, aliasKeys: [p], keys: { fromGuests: true } },
      plain: { title: 'Plain', key: storedShortcut('j', { command: true }), aliasKeys: [storedShortcut('h', { command: true })] },
      pan: { title: 'Pan', key: storedShortcut('↑', { shift: true }), keys: { yieldToText: true } },
      shot: { title: 'Shot', key: storedShortcut('9', { command: true }) },
    }, { palette: run, plain: run, pan: run, shot: { run: () => {}, requires: ['screenCapture'] } }))
    const model = buildMenuModel()
    expect(model.hidden).toEqual([
      { action: 'plain', label: 'Plain', shortcut: storedShortcut('j', { command: true }) },
      { action: 'plain', label: 'Plain', shortcut: storedShortcut('h', { command: true }) },
    ])
    expect(model.guestKeys).toEqual([{ action: 'palette', shortcut: k }, { action: 'palette', shortcut: p }])
  })

  it('registers no accelerator for actions with a key policy or a panel claim', () => {
    registerPanelDefinitions([
      { type: 'claimer', label: 'Claimer', icon: 'globe', requires: [], claimsShortcuts: ['claimed'] } as unknown as AnyPanelDefinition,
    ])
    stops.push(registerActions({
      held: { title: 'Held', key: storedShortcut('w', { command: true }), menu: { bar: 'file', group: 'close' }, keys: { noRepeat: true } },
      claimed: { title: 'Claimed', key: storedShortcut('=', { command: true }), menu: { bar: 'file', group: 'close' } },
      free: { title: 'Free', key: storedShortcut('o', { command: true }), menu: { bar: 'file', group: 'close' } },
    }, { held: run, claimed: run, free: run }))
    const file = buildMenuModel().bar.find((menu) => menu.id === 'file')!
    const register = Object.fromEntries(file.items.flatMap((item) => (item.type === 'action' ? [[item.action, item.registerShortcut]] : [])))
    expect(register).toEqual({ held: false, claimed: false, free: true })
    // The key still shows.
    expect(file.items.find((item) => item.type === 'action' && item.action === 'held')).toMatchObject({ shortcut: storedShortcut('w', { command: true }) })
  })

  it('drops aliases of an unbound action', () => {
    stops.push(registerActions({
      zoom: { title: 'Zoom', key: storedShortcut(''), aliasKeys: [storedShortcut('+', { command: true })] },
    }, { zoom: run }))
    expect(buildMenuModel().hidden).toEqual([])
  })

  it('answers no key while a shortcut recorder listens', () => {
    stops.push(registerActions({
      free: { title: 'Free', key: storedShortcut('o', { command: true }), menu: { bar: 'file', group: 'close' } },
      hiddenKey: { title: 'Hidden', key: storedShortcut('j', { command: true }) },
      guest: { title: 'Guest', key: storedShortcut('k', { command: true }), keys: { fromGuests: true } },
    }, { free: run, hiddenKey: run, guest: run }))
    setShortcutRecording(true)
    try {
      const model = buildMenuModel()
      const file = model.bar.find((menu) => menu.id === 'file')!
      expect(file.items.find((item) => item.type === 'action' && item.action === 'free')).toMatchObject({ registerShortcut: false })
      expect(model.hidden).toEqual([])
      expect(model.guestKeys).toEqual([])
    } finally {
      setShortcutRecording(false)
    }
  })
})
