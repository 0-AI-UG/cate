// Opening a folder of a machine this device runs commands on (SSH, WSL) as a
// workspace: the runtime is installed there first when it is missing, then
// the folder is recorded and opened like any workspace; its connection runs
// the machine's bridge.

import type { SshMachine } from '@runtime/daemon/contract'

/** `machines` with `machine` saved (added or replaced by id). */
export function withMachine(machines: readonly SshMachine[], machine: SshMachine): SshMachine[] {
  return machines.some((m) => m.id === machine.id)
    ? machines.map((m) => (m.id === machine.id ? machine : m))
    : [...machines, machine]
}

/** The folders from `/` down to `path`, for a breadcrumb. */
export function crumbsOf(path: string): Array<{ name: string; path: string }> {
  const out = [{ name: '/', path: '/' }]
  let current = ''
  for (const part of path.split('/').filter(Boolean)) {
    current += `/${part}`
    out.push({ name: part, path: current })
  }
  return out
}
