import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { expect, it } from 'vitest'
import { setMachineResolver } from '@kernel/rpc/client'
import type { MachineProxy } from '@kernel/rpc/contract'
import { usePower } from './index'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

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
