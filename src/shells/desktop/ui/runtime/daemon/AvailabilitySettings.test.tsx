;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { beforeEach, expect, it, vi } from 'vitest'

const h = vi.hoisted(() => ({
  info: vi.fn(),
  set: vi.fn(async () => {}),
  values: {} as Record<string, unknown>,
  power: vi.fn(async () => {}),
  devices: [] as { name: string; admittedBy: string }[],
}))
const machine = vi.hoisted(() => ({
  runtime: { info: h.info },
  pairing: {
    watch: () => ({
      onEvent: (fn: (e: unknown) => void) => fn({ kind: 'snapshot', snapshot: h.devices }),
      done: new Promise(() => {}),
      cancel: () => {},
    }),
  },
}))
vi.mock('../../kernel/rpc', () => ({ useMachine: () => machine }))
vi.mock('../../kernel/settings', () => ({
  useMachineSetting: (_machine: string, key: string) => h.values[key],
  setMachineSetting: h.set,
}))
vi.mock('../power', () => ({ usePower: () => ({ power: { set: h.power }, state: { requested: false, active: false, endsAt: null, canKeepScreenOn: true }, known: true }) }))

import { installMockClientUi } from '../../../../../test/clientUi'
import { AvailabilitySettings } from './AvailabilitySettings'

const laptop = { version: '1.0.0', protocol: [1, 0], pid: 1, clients: [], machineName: 'MacBook', machineSleeps: true }
const server = { ...laptop, machineName: 'vps-1', machineSleeps: false }

beforeEach(() => {
  h.info.mockReset()
  h.set.mockClear()
  h.power.mockClear()
  h.values = { keepRunningWhile: ['agents', 'commands', 'clients'], runtimeNetwork: 'cateConnect', keepScreenOn: false }
  h.devices = []
})

async function render(run: (host: HTMLElement) => Promise<void>) {
  const host = document.createElement('div')
  document.body.appendChild(host)
  const root = createRoot(host)
  try {
    await act(async () => root.render(<AvailabilitySettings machine="this" />))
    await run(host)
  } finally {
    act(() => root.unmount())
    host.remove()
  }
}

// Each choice is a DropdownSelect: its trigger shows the label, its options open in a popover.
const rowOf = (host: HTMLElement, label: string) => [...host.querySelectorAll<HTMLElement>('[data-srow]')].find((row) => row.textContent?.startsWith(label))!
const trigger = (host: HTMLElement, row = 'After closing') => rowOf(host, row).querySelector<HTMLButtonElement>('button[aria-haspopup="listbox"]')!
const shown = (host: HTMLElement) => trigger(host).textContent
const options = async (host: HTMLElement) => {
  await act(async () => trigger(host).click())
  const labels = [...document.querySelectorAll('[role="option"]')].map((o) => o.textContent)
  await act(async () => trigger(host).click())
  return labels
}
const pick = async (host: HTMLElement, label: string, row?: string) => {
  await act(async () => trigger(host, row).click())
  await act(async () => [...document.querySelectorAll<HTMLButtonElement>('[role="option"]')].find((o) => o.textContent === label)!.click())
}

it('on a laptop: finish comes first, picks store triggers, the toggle drops commands', async () => {
  h.info.mockResolvedValue(laptop)
  await render(async (host) => {
    expect(host.textContent).toContain('Cate on MacBook')
    expect(await options(host)).toEqual(['Stop it', 'Finish running work', 'Keep available'])
    expect(shown(host)).toBe('Finish running work')
    expect(host.textContent).toContain('MacBook stays awake')

    await act(async () => host.querySelector<HTMLButtonElement>('[role="switch"]')!.click())
    expect(h.set).toHaveBeenLastCalledWith('this', 'keepRunningWhile', ['agents', 'clients'])

    await pick(host, 'Stop it')
    expect(h.set).toHaveBeenLastCalledWith('this', 'keepRunningWhile', ['clients'])
  })
})

it('on a server: always comes first and is recommended, with no talk of sleep', async () => {
  h.info.mockResolvedValue(server)
  await render(async (host) => {
    expect(host.textContent).toContain('Cate on vps-1 (server)')
    expect((await options(host))[0]).toBe('Keep available (recommended)')
    expect(host.textContent).not.toMatch(/Keep awake|battery/)
  })
})

it('warns that paired devices cannot connect while the computer sleeps, until it stays available', async () => {
  h.info.mockResolvedValue(laptop)
  h.devices = [{ name: 'iPhone', admittedBy: 'pairing' }, { name: 'MacBook', admittedBy: 'machineUser' }]
  await render(async (host) => {
    expect(host.textContent).toContain('iPhone cannot connect while MacBook sleeps')
    const stay = [...host.querySelectorAll('button')].find((b) => b.textContent === 'Stay available')!
    await act(async () => stay.click())
    expect(h.set).toHaveBeenLastCalledWith('this', 'keepRunningWhile', ['always'])
  })
})

it('names a custom list', async () => {
  h.info.mockResolvedValue(laptop)
  h.values.keepRunningWhile = ['commands']
  await render(async (host) => {
    expect(shown(host)).toBe('Custom')
    expect(host.textContent).toContain('Set by hand in the computer\'s settings.json')
  })
})

it('replaces the spinner with the error and a retry when the computer does not answer', async () => {
  h.info.mockRejectedValueOnce(new Error('unreachable'))
  await render(async (host) => {
    expect(host.querySelector('.animate-spin')).toBeNull()
    expect(host.textContent).toContain('unreachable')
    const retry = [...host.querySelectorAll('button')].find((b) => b.textContent === 'Retry')!

    h.info.mockResolvedValueOnce({ ...laptop, version: '9.9.9' })
    await act(async () => retry.click())
    expect(h.info).toHaveBeenCalledTimes(2)
    expect(host.textContent).toContain('Cate 9.9.9')
    expect(host.textContent).not.toContain('Retry')
  })
})

it('keeps the computer awake for a while', async () => {
  h.info.mockResolvedValue(laptop)
  await render(async (host) => {
    await pick(host, '1 hour', 'Keep awake')
    expect(h.power).toHaveBeenCalledExactlyOnceWith({ duration: 60 })
  })
})

it('widens network access at once and asks before cutting devices off', async () => {
  h.info.mockResolvedValue(laptop)
  h.values.runtimeNetwork = 'sameNetwork'
  const ui = installMockClientUi()
  await render(async (host) => {
    await pick(host, 'Anywhere', 'Network access')
    expect(h.set).toHaveBeenLastCalledWith('this', 'runtimeNetwork', 'cateConnect')
    expect(ui.confirm).not.toHaveBeenCalled()
    h.set.mockClear()
    await pick(host, 'Off', 'Network access')
    expect(ui.confirm).toHaveBeenCalledOnce()
    expect(h.set).not.toHaveBeenCalled()
  })
})
