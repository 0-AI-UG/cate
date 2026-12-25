import { expect, it } from 'vitest'
import { readComputerName, type NameSources } from './computerName'

const sources = (over: Partial<NameSources>): NameSources => ({
  platform: 'darwin',
  hostname: () => 'Mac.fritz.box',
  macName: () => { throw new Error('none') },
  machineInfo: () => { throw new Error('none') },
  ...over,
})

it('calls a Mac what its owner called it, not what the router does', () => {
  expect(readComputerName(sources({ macName: () => 'MacBook Pro von Anton\n' }))).toBe('MacBook Pro von Anton')
})

it('calls a Linux computer by its pretty name when it has one', () => {
  expect(readComputerName(sources({ platform: 'linux', machineInfo: () => 'CHASSIS=server\nPRETTY_HOSTNAME="Build Box"\n' }))).toBe('Build Box')
  expect(readComputerName(sources({ platform: 'linux', hostname: () => 'vps-1', machineInfo: () => 'CHASSIS=server\n' }))).toBe('vps-1')
})

it('leaves the network out of a host name', () => {
  expect(readComputerName(sources({}))).toBe('Mac')
  expect(readComputerName(sources({ platform: 'win32', hostname: () => 'DESKTOP-7' }))).toBe('DESKTOP-7')
})
