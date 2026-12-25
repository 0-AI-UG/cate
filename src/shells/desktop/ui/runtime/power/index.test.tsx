import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { setMachineResolver } from '@kernel/rpc/client'
import type { MachineProxy } from '@kernel/rpc/contract'
import { powerCapability } from '@runtime/power/contract'
import { connectRefusingMachine } from '../../../../../test/refusingMachine'
import { usePower } from './index'

const env = globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }
beforeEach(() => { env.IS_REACT_ACT_ENVIRONMENT = true })
afterEach(() => { env.IS_REACT_ACT_ENVIRONMENT = false })

function Probe({ machine }: { machine: string }) {
  const { state, known } = usePower(machine)
  return <>{known ? `requested: ${state.requested}` : `unknown: ${state.requested}`}</>
}

it('never shows the state of one machine as that of another', async () => {
  const says = (snapshot: object | null) => ({
    power: { subscribe: () => ({ onEvent: (listener: (event: unknown) => void) => { if (snapshot) queueMicrotask(() => listener({ kind: 'snapshot', rev: 0, snapshot })) }, cancel: () => {}, done: new Promise(() => {}) }) },
  })
  const machines: Record<string, object> = { awake: says({ requested: true }), silent: says(null) }
  const stop = setMachineResolver((key) => machines[key] as MachineProxy)
  const host = document.createElement('div')
  const root = createRoot(host)
  try {
    await act(async () => root.render(<Probe machine="awake" />))
    expect(host.textContent).toBe('requested: true')
    await act(async () => root.render(<Probe machine="silent" />))
    expect(host.textContent).toBe('unknown: false')
  } finally {
    act(() => root.unmount())
    stop()
  }
})

it('follows keep-awake again once a computer that refused this client accepts it', async () => {
  env.IS_REACT_ACT_ENVIRONMENT = false
  const computer = connectRefusingMachine()
  const power = { requested: false, endsAt: null, busy: false, holding: false, canKeepScreenOn: false, lid: null }
  computer.machine.server.register(powerCapability, {
    get: () => power, set: () => power, setLid: () => power,
    subscribe: (_params, sink, _ctx) => { sink.emit({ kind: 'snapshot', rev: 0, snapshot: { ...power } }) },
  })
  const host = document.createElement('div')
  const root = createRoot(host)
  const shows = (text: string) => vi.waitFor(() => expect(host.textContent).toBe(text))
  try {
    root.render(<Probe machine="m" />)
    await shows('requested: false')
    await computer.refuse()
    await shows('unknown: false')
    power.requested = true
    await computer.acceptAgain()
    await shows('requested: true')
  } finally {
    root.unmount()
    computer.dispose()
  }
})
