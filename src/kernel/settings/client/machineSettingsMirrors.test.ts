import { connectRefusingMachine } from '../../../test/refusingMachine'
import { settingsCapability } from '@kernel/settings/contract/capability'
import { afterEach, expect, it, vi } from 'vitest'
import { setMachineResolver } from '@kernel/rpc/client'
import type { MachineProxy } from '@kernel/rpc/contract'
import { machineSettingsTable } from '@panels/settings'
import { createMachineSettingsMirrors } from './machineSettingsMirrors'

function fakeMachine(runtimeNetwork: string): MachineProxy {
  const settings = {
    set: async () => {},
    subscribe: () => ({
      onEvent: (listener: (event: unknown) => void) => {
        queueMicrotask(() => listener({ kind: 'snapshot', rev: 0, snapshot: { ...machineSettingsTable.defaults, runtimeNetwork } }))
        return () => {}
      },
      cancel: () => {},
      done: new Promise(() => {}),
    }),
  }
  return { settings } as unknown as MachineProxy
}

let stop: () => void = () => {}
afterEach(() => stop())

it('mirrors a machine on first use and drops it when the machine goes', async () => {
  const machines = new Map<string, MachineProxy>([['mac', fakeMachine('sameNetwork')]])
  const removeResolver = setMachineResolver((id) => machines.get(id) ?? null)
  const mirrors = createMachineSettingsMirrors(machineSettingsTable)
  stop = () => { mirrors.dispose(); removeResolver() }

  expect(mirrors.of('other')).toBeNull()
  expect(mirrors.values('other')).toBe(machineSettingsTable.defaults)

  const one = vi.fn()
  const every = vi.fn()
  mirrors.subscribe(one, 'mac')
  mirrors.subscribe(every)
  const mirror = mirrors.of('mac')!
  expect(mirrors.of('mac')).toBe(mirror)
  await mirror.ready
  expect(mirrors.values('mac').runtimeNetwork).toBe('sameNetwork')
  expect(mirrors.values('mac')).toBe(mirrors.values('mac'))
  expect(one).toHaveBeenCalled()
  expect(every).toHaveBeenCalled()

  machines.delete('mac')
  setMachineResolver((id) => machines.get(id) ?? null)
  expect(mirrors.of('mac')).toBeNull()
  expect(mirrors.values('mac')).toBe(machineSettingsTable.defaults)
})

it('follows the settings again once a machine that refused this client accepts it', async () => {
  const computer = connectRefusingMachine()
  const mirrors = createMachineSettingsMirrors(machineSettingsTable)
  let runtimeNetwork = 'off'
  computer.machine.server.register(settingsCapability, {
    getAll: () => ({}),
    set: () => {},
    subscribe: (_params, sink, _ctx) => { sink.emit({ kind: 'snapshot', rev: 0, snapshot: { ...machineSettingsTable.defaults, runtimeNetwork } }) },
  })
  try {
    mirrors.subscribe(() => {}, 'm')
    await mirrors.of('m')!.ready
    await computer.refuse()
    runtimeNetwork = 'sameNetwork'
    await computer.acceptAgain()
    await vi.waitFor(() => expect(mirrors.values('m').runtimeNetwork).toBe('sameNetwork'))
  } finally {
    mirrors.dispose()
    computer.dispose()
  }
})
