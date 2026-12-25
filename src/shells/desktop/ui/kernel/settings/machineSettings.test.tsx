import { afterEach, describe, expect, it, vi } from 'vitest'
import { createRoot } from 'react-dom/client'
import { act } from 'react'
import { setMachineResolver } from '@kernel/rpc/client'
import type { ChannelEvent, MachineProxy } from '@kernel/rpc/contract'
import { machineSettingsTable, type MachineSettings } from '@panels/settings'
import { setMachineSetting, useMachineSetting, machineSettingsFor } from './index'

type Event = ChannelEvent<MachineSettings, Partial<MachineSettings>>

function fakeMachine() {
  let listener: ((e: Event) => void) | null = null
  let rev = 0
  const set = vi.fn(async ({ key, value }: { key: string; value: unknown }) => {
    listener?.({ kind: 'change', rev: ++rev, change: { [key]: value } })
  })
  const machine = {
    settings: {
      set,
      subscribe: () => ({
        onEvent: (l: (e: Event) => void) => {
          listener = l
          queueMicrotask(() => l({ kind: 'snapshot', rev, snapshot: { ...machineSettingsTable.defaults, cliEnabled: false } }))
          return () => { listener = null }
        },
        cancel: () => {},
        done: new Promise(() => {}),
      }),
    },
  } as unknown as MachineProxy
  return { machine, set }
}

let uninstall: () => void = () => {}
afterEach(() => uninstall())

describe('machine settings hooks', () => {
  it('mirror the machine and send edits to it', async () => {
    const { machine, set } = fakeMachine()
    uninstall = setMachineResolver((id) => (id === 'this' ? machine : null))
    const host = document.createElement('div')
    const root = createRoot(host)
    function Probe() {
      return <span>{String(useMachineSetting('this', 'cliEnabled'))}</span>
    }
    act(() => root.render(<Probe />))
    await act(async () => { await machineSettingsFor('this')!.ready })
    expect(host.textContent).toBe('false')
    await act(async () => { await setMachineSetting('this', 'cliEnabled', true) })
    expect(set).toHaveBeenCalledWith({ key: 'cliEnabled', value: true })
    expect(host.textContent).toBe('true')
    act(() => root.unmount())
  })

  it('read defaults and refuse edits while there is no such machine', async () => {
    uninstall = setMachineResolver(() => null)
    expect(machineSettingsFor('ssh:box')).toBeNull()
    await expect(setMachineSetting('ssh:box', 'cliEnabled', false)).rejects.toThrow(/Not connected/)
  })
})
