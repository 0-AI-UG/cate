import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { afterAll, afterEach, beforeEach, expect, it, vi } from 'vitest'
import { createMemoryShortcutRegistry, declareActions, installShortcutRegistry, shortcutRegistry } from '@kernel/interaction'
import { storedShortcut } from '@kernel/interaction/contract'
import { registerActions } from '@client/host'
import { SettingsSearchContext } from '../../../kernel/interaction'
import { handleShortcutKey } from '../../actions/useShortcuts'
import { ShortcutsSetting } from './ShortcutsSetting'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true
Object.defineProperty(navigator, 'platform', { value: 'MacIntel', configurable: true })

const run = vi.fn()
const stopActions = registerActions({
  'rec.alpha': { title: 'Rec Alpha', key: storedShortcut('j', { command: true }) },
  'rec.beta': { title: 'Rec Beta', key: storedShortcut('k', { command: true, option: true }) },
}, { 'rec.alpha': { run }, 'rec.beta': { run } })
afterAll(stopActions)

let host: HTMLDivElement
let root: ReturnType<typeof createRoot>
beforeEach(() => {
  installShortcutRegistry(createMemoryShortcutRegistry())
  run.mockClear()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  act(() => root.render(
    <SettingsSearchContext.Provider value={{ query: 'rec ', sectionMatched: false }}>
      <ShortcutsSetting />
    </SettingsSearchContext.Provider>,
  ))
  // The window's keyboard, registered before the recorder's listener.
  document.addEventListener('keydown', handleShortcutKey, { capture: true })
})
afterEach(() => {
  document.removeEventListener('keydown', handleShortcutKey, { capture: true })
  act(() => root.unmount())
  host.remove()
})

const recorder = (title: string) =>
  [...host.querySelectorAll('[data-srow]')].find((row) => row.textContent?.includes(title))!.querySelector('button')!
const press = (init: KeyboardEventInit) => act(() => { document.dispatchEvent(new KeyboardEvent('keydown', { cancelable: true, bubbles: true, ...init })) })

it('records a chord without running it', () => {
  act(() => recorder('Rec Beta').click())
  expect(recorder('Rec Beta').textContent).toBe('Press keys...')
  press({ key: 'j', code: 'KeyJ', metaKey: true })
  expect(run).not.toHaveBeenCalled()
  expect(shortcutRegistry().resolved()['rec.beta']).toEqual(storedShortcut('j', { command: true }))
})

it('stores letters by physical key, so Option does not change them', () => {
  act(() => recorder('Rec Alpha').click())
  press({ key: 'ß', code: 'KeyS', metaKey: true, altKey: true })
  expect(shortcutRegistry().resolved()['rec.alpha']).toEqual(storedShortcut('s', { command: true, option: true }))
  expect(recorder('Rec Alpha').textContent).toBe('⌥⌘S')
})

it('warns about a chord bound elsewhere and clears the other binding on request', () => {
  act(() => recorder('Rec Beta').click())
  press({ key: 'j', code: 'KeyJ', metaKey: true })
  const alert = host.querySelector('[role="alert"]')!
  expect(alert.textContent).toContain('Also bound to Rec Alpha')
  act(() => alert.querySelector('button')!.click())
  expect(shortcutRegistry().resolved()['rec.alpha'].key).toBe('')
  expect(shortcutRegistry().resolved()['rec.beta']).toEqual(storedShortcut('j', { command: true }))
  expect(host.querySelector('[role="alert"]')).toBeNull()
})

it('runs actions again once recording ends', () => {
  act(() => recorder('Rec Beta').click())
  press({ key: 'Escape', code: 'Escape' })
  press({ key: 'j', code: 'KeyJ', metaKey: true })
  expect(run).toHaveBeenCalledOnce()
})
