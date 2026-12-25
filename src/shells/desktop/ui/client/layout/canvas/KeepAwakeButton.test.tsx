;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { expect, it, vi } from 'vitest'
import type { KeepAwakeDuration, LidState, PowerState } from '@runtime/power/contract/capability'

const h = vi.hoisted(() => ({ power: null as unknown, screenOn: false, setSetting: vi.fn(async () => {}), here: true }))
vi.mock('../../../kernel/rpc', async (original) => ({ ...await original<object>(), useMachine: () => ({ power: h.power }) }))
vi.mock('../../../kernel/settings', () => ({ useMachineSetting: () => h.screenOn, setMachineSetting: h.setSetting }))
vi.mock('../../../app/app', () => ({ tryClientApp: () => ({ connections: { machine: () => ({ reachesClientNetwork: h.here }) } }) }))

import { ActionBar } from '../../../kernel/interaction'
import { KeepAwakeButton } from './KeepAwakeButton'

function fakePower(canKeepScreenOn = false, lid: LidState | null = null) {
  let state: PowerState = { requested: false, endsAt: null, busy: false, holding: false, canKeepScreenOn, lid }
  let rev = 0
  const listeners = new Set<(event: unknown) => void>()
  const emit = () => { for (const l of listeners) l({ kind: 'snapshot', rev: ++rev, snapshot: state }) }
  const set = vi.fn(async ({ duration }: { duration: KeepAwakeDuration }) => {
    state = { ...state, requested: duration !== false, endsAt: typeof duration === 'number' ? Date.now() + duration * 60_000 : null }
    emit()
    return state
  })
  const setLid = vi.fn(async ({ on }: { on: boolean }) => {
    state = { ...state, requested: on, lid: on ? 'on' : 'off' }
    emit()
    return state
  })
  return {
    set,
    setLid,
    get: async () => state,
    subscribe: () => ({
      onEvent(listener: (event: unknown) => void) {
        listeners.add(listener)
        queueMicrotask(emit)
        return () => listeners.delete(listener)
      },
      cancel() { listeners.clear() },
      done: new Promise(() => {}),
    }),
  }
}

function hover(element: Element) {
  element.dispatchEvent(new MouseEvent('mouseover', { bubbles: true, relatedTarget: document.body }))
  vi.advanceTimersByTime(200)
}

it('opens duration choices on hover, starts a timer, and shows remaining time', async () => {
  const originalMatchMedia = window.matchMedia
  const power = fakePower()
  h.power = power
  window.matchMedia = vi.fn(() => ({ matches: true })) as never
  const host = document.createElement('div')
  document.body.appendChild(host)
  const root = createRoot(host)
  try {
    await act(async () => root.render(<ActionBar><KeepAwakeButton workspaceId="this/ws" tooltipPlacement="top" /></ActionBar>))
    vi.useFakeTimers()
    const button = host.querySelector('button')!
    act(() => { button.focus(); vi.runAllTimers() })
    expect(document.querySelector('[role="tooltip"]')?.textContent).toContain('Keep awake: off')
    act(() => hover(button))
    expect(document.querySelectorAll('[role="menuitem"]')).toHaveLength(4)
    await act(async () => (document.querySelector('[aria-label="Keep awake for 30m"]') as HTMLButtonElement).click())
    expect(power.set).toHaveBeenCalledWith({ duration: 30 })
    expect(button.textContent).toContain('30m')
    act(() => vi.advanceTimersByTime(60_000))
    expect(button.textContent).toContain('29m')
    act(() => hover(button))
    await act(async () => (document.querySelector('[aria-label="Keep awake unlimited"]') as HTMLButtonElement).click())
    expect(power.set).toHaveBeenLastCalledWith({ duration: null })
    expect(button.textContent).toContain('∞')
    act(() => hover(button))
    await act(async () => (document.querySelector('[aria-label="Turn off"]') as HTMLButtonElement).click())
    expect(power.set).toHaveBeenLastCalledWith({ duration: false })
    expect(button.textContent).not.toContain('∞')
    await act(async () => button.click())
    expect(power.set).toHaveBeenLastCalledWith({ duration: null })
    await act(async () => button.click())
    expect(power.set).toHaveBeenLastCalledWith({ duration: false })
  } finally {
    act(() => root.unmount())
    host.remove()
    window.matchMedia = originalMatchMedia
    vi.useRealTimers()
  }
})

it('flips "Keep screen on" by its digit, leaving the popup open; only for a screen of this machine', async () => {
  const host = document.createElement('div')
  document.body.appendChild(host)
  const root = createRoot(host)
  const render = () => act(async () => root.render(<ActionBar><KeepAwakeButton workspaceId="this/ws" /></ActionBar>))
  const screen = () => document.querySelector('[role="menuitemcheckbox"]')
  const press = (key: string) => act(async () => { document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })) })
  const originalMatchMedia = window.matchMedia
  window.matchMedia = vi.fn(() => ({ matches: true })) as never
  h.power = fakePower(true)
  try {
    await render()
    vi.useFakeTimers()
    act(() => hover(host.querySelector('button')!))
    expect(screen()?.textContent).toBe('Keep screen on')
    expect(screen()?.getAttribute('aria-checked')).toBe('false')
    expect(screen()?.getAttribute('data-key')).toBe('5')
    await press('5')
    expect(h.setSetting).toHaveBeenLastCalledWith('this', 'keepScreenOn', true)
    h.screenOn = true
    await render()
    expect(screen()?.getAttribute('aria-checked')).toBe('true')
    await press('5')
    expect(h.setSetting).toHaveBeenLastCalledWith('this', 'keepScreenOn', false)
    await press('4')
    expect(host.querySelector('button')!.getAttribute('aria-label')).toBe('Keep awake: unlimited, screen on')

    h.here = false
    await render()
    act(() => hover(host.querySelector('button')!))
    expect(document.querySelectorAll('[role="menuitem"]').length).toBeGreaterThan(0)
    expect(screen()).toBeNull()
  } finally {
    act(() => root.unmount())
    host.remove()
    Object.assign(h, { screenOn: false, here: true })
    window.matchMedia = originalMatchMedia
    vi.useRealTimers()
  }
})

it('runs with the lid closed by its digit, where this machine has a lid, and warns when a restart left it so', async () => {
  const host = document.createElement('div')
  document.body.appendChild(host)
  const root = createRoot(host)
  const button = () => host.querySelector('button')!
  const row = () => [...document.querySelectorAll('[role="menuitemcheckbox"]')].find((one) => one.textContent === 'Run with lid closed')
  const show = async (power: ReturnType<typeof fakePower>) => {
    h.power = power
    await act(async () => root.render(<ActionBar><KeepAwakeButton workspaceId="this/ws" /></ActionBar>))
    act(() => hover(button()))
  }
  vi.useFakeTimers()
  try {
    await show(fakePower(true, null))
    expect(row()).toBeUndefined()

    const power = fakePower(true, 'off')
    await show(power)
    expect(row()?.getAttribute('aria-checked')).toBe('false')
    expect(row()?.getAttribute('data-key')).toBe('6')
    await act(async () => { document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: '6', bubbles: true, cancelable: true })) })
    expect(power.setLid).toHaveBeenLastCalledWith({ on: true })
    expect(row()?.getAttribute('aria-checked')).toBe('true')
    expect(button().getAttribute('aria-label')).toBe('Keep awake: unlimited, runs with lid closed')

    const left = fakePower(true, 'left')
    await show(left)
    expect(button().getAttribute('aria-label')).toContain('closing the lid does not sleep this computer')
    expect(row()?.getAttribute('aria-checked')).toBe('true')
    await act(async () => (row() as HTMLButtonElement).click())
    expect(left.setLid).toHaveBeenLastCalledWith({ on: false })

    h.here = false
    await show(fakePower(true, 'off'))
    expect(row()).toBeUndefined()
  } finally {
    act(() => root.unmount())
    host.remove()
    h.here = true
    vi.useRealTimers()
  }
})
