// What a computer is called wherever a person reads it: the name they (or the
// system) gave it, never its network name, which the router may choose
// (`Mac.fritz.box`). The daemon and the desktop both ask here, so a computer
// has one name as a machine and as a device.

import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import os from 'node:os'

export interface NameSources {
  platform: NodeJS.Platform
  hostname(): string
  /** macOS: the name in System Settings; throws when it cannot be read. */
  macName(): string
  /** Linux: `/etc/machine-info`; throws when there is none. */
  machineInfo(): string
}

const system: NameSources = {
  platform: process.platform,
  hostname: () => os.hostname(),
  macName: () => execFileSync('/usr/sbin/scutil', ['--get', 'ComputerName'], { encoding: 'utf8', timeout: 2_000, stdio: ['ignore', 'pipe', 'ignore'] }),
  machineInfo: () => readFileSync('/etc/machine-info', 'utf8'),
}

function givenName(sources: NameSources): string {
  try {
    if (sources.platform === 'darwin') return sources.macName().trim()
    if (sources.platform === 'linux') {
      const value = /^PRETTY_HOSTNAME=(.*)$/m.exec(sources.machineInfo())?.[1] ?? ''
      return value.trim().replace(/^(["'])(.*)\1$/, '$2').trim()
    }
  } catch { /* no given name */ }
  return ''
}

/** The given name, else the host name without its network. */
export function readComputerName(sources: NameSources = system): string {
  return givenName(sources) || sources.hostname().split('.')[0] || 'Computer'
}

let name: string | undefined

/** This computer's name, read once per process. */
export const computerName = (): string => name ??= readComputerName()
