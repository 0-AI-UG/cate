import { describe, expect, expectTypeOf, it } from 'vitest'
import { composeSettings, defineSettings, numberIn, oneOf, setting } from './define'
import { machineSettingsTable, type MachineSettings } from '@panels/settings'
import { clientSettingsTable, type ClientSettings } from '../../../shells/desktop/settings'

describe('defineSettings composition', () => {
  const a = defineSettings({ scope: 'client', keys: { size: setting(12, numberIn(8, 32, { integer: true })), name: setting('') } })
  const b = defineSettings({ scope: 'client', keys: { mode: setting<'x' | 'y'>('x', oneOf('x', 'y')) } })
  const w = defineSettings({ scope: 'machine', keys: { on: setting(true) } })

  it('composes one scope, with defaults and validation', () => {
    const table = composeSettings<{ size: number; name: string; mode: 'x' | 'y' }>('client', [a, b, w])
    expect(table.keys).toEqual(['size', 'name', 'mode'])
    expect(table.defaults).toEqual({ size: 12, name: '', mode: 'x' })
    expect(table.validate('size', 20)).toBe(true)
    expect(table.validate('size', 20.5)).toBe(false)
    expect(table.validate('size', '20')).toBe(false)
    expect(table.validate('size', Number.NaN)).toBe(false)
    expect(table.validate('mode', 'z')).toBe(false)
    expect(table.validate('on', true)).toBe(false)
    expect(table.normalize({ size: 40, name: 'n', mode: 'y', extra: 1 })).toEqual({ size: 12, name: 'n', mode: 'y' })
    expect(table.normalize('garbage')).toEqual(table.defaults)
  })

  it('refuses a key declared twice', () => {
    const dup = defineSettings({ scope: 'client', keys: { name: setting('x') } })
    expect(() => composeSettings('client', [a, dup])).toThrow(/declared twice/)
  })
})

describe('composed slices', () => {
  it('keep the scopes disjoint', () => {
    const machine = new Set<string>(machineSettingsTable.keys)
    for (const key of clientSettingsTable.keys) expect(machine.has(key)).toBe(false)
  })

  it('default the runtime keys and validate agentHookInjection as one value', () => {
    expect(machineSettingsTable.defaults.keepRunningWhile).toEqual(['clients'])
    expect(machineSettingsTable.validate('keepRunningWhile', ['agents', 'always'])).toBe(true)
    expect(machineSettingsTable.validate('keepRunningWhile', ['sometimes'])).toBe(false)
    expect(machineSettingsTable.defaults.runtimeNetwork).toBe('off')
    expect(machineSettingsTable.validate('agentHookInjection', { claude: 'on', codex: 'off' })).toBe(true)
    expect(machineSettingsTable.validate('agentHookInjection', { ws1: { claude: 'on' } })).toBe(false)
  })

  it('checks values', () => {
    expect(clientSettingsTable.validate('uiScale', 2)).toBe(false)
    expect(clientSettingsTable.validate('canvasGridStyle', 'dots')).toBe(true)
    expect(clientSettingsTable.validate('customShortcuts', { 'panel.new.terminal': { key: 'k', command: true, shift: false, option: false, control: false } })).toBe(true)
    expect(clientSettingsTable.validate('customShortcuts', { zoomIn: { key: 42 } })).toBe(false)
    expect(machineSettingsTable.validate('terminalScrollback', 50)).toBe(false)
    expect(machineSettingsTable.validate('browserSearchEngine', 'brave')).toBe(true)
    expect(machineSettingsTable.validate('runtimeNetwork', 'lan')).toBe(false)
  })


  it('types the composed settings', () => {
    expectTypeOf<ClientSettings['uiScale']>().toEqualTypeOf<number>()
    expectTypeOf<ClientSettings['canvasGridStyle']>().toEqualTypeOf<'dots' | 'lines' | 'none'>()
    expectTypeOf<MachineSettings['runtimeNetwork']>().toEqualTypeOf<'off' | 'sameNetwork' | 'cateConnect'>()
    expectTypeOf<MachineSettings['cliEnabled']>().toEqualTypeOf<boolean>()
  })
})
