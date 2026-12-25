// The `machines` device document: how this device reaches each machine, what
// it last heard from it (to show while it is offline), and how the sidebar is
// arranged here.

import type { MachineTarget } from '@client/connections'
import { isMachine } from '@runtime/daemon/contract'
import type { NetworkEndpoint } from '@runtime/transports/contract'
import type { WorkspaceEntry as MachineWorkspace } from '@runtime/workspaces/contract'
import { keyOf } from './address'

export const MACHINES_DOCUMENT = 'machines'

export type StoredWorkspace = Pick<MachineWorkspace, 'id' | 'root' | 'name' | 'lastOpenedAt'>

export interface StoredMachine {
  /** A paired machine's carries its pinned key. */
  target: MachineTarget
  /** The name it last reported. */
  name?: string
  /** Its workspaces as last heard. */
  workspaces: StoredWorkspace[]
}

export interface MachinesFile {
  machines: StoredMachine[]
  /** Sidebar order by workspace id; the others follow, machine by machine. */
  order: string[]
  /** Workspaces the sidebar does not show on this device. */
  hidden: string[]
}

const isStr = (v: unknown): v is string => typeof v === 'string' && v.length > 0
const isNum = (v: unknown): v is number => typeof v === 'number' && Number.isFinite(v)
const objects = (v: unknown): Record<string, unknown>[] =>
  Array.isArray(v) ? v.filter((x): x is Record<string, unknown> => !!x && typeof x === 'object') : []
const strings = (v: unknown): string[] => Array.isArray(v) ? [...new Set(v.filter(isStr))] : []

function endpointsOf(value: unknown): NetworkEndpoint[] {
  return objects(value).flatMap((e): NetworkEndpoint[] => {
    if (e.kind === 'connect') return [{ kind: 'connect' }]
    return e.kind === 'lan' && isStr(e.address) && isNum(e.port) ? [{ kind: 'lan', address: e.address, port: e.port }] : []
  })
}

function targetOf(value: unknown): MachineTarget | null {
  const t = (value ?? {}) as Record<string, unknown>
  if (t.kind === 'this') return { kind: 'this' }
  if (t.kind === 'paired') return isStr(t.machineId) && isStr(t.publicKey) ? { kind: 'paired', machineId: t.machineId, endpoints: endpointsOf(t.endpoints), publicKey: t.publicKey } : null
  return isMachine(value) ? value : null
}

/** Keeps the well-formed parts of a hand-edited or missing file. */
export function readMachinesFile(value: unknown): MachinesFile {
  const raw = (value && typeof value === 'object' ? value : {}) as Partial<Record<keyof MachinesFile, unknown>>
  const machines = new Map<string, StoredMachine>()
  for (const m of objects(raw.machines)) {
    const target = targetOf(m.target)
    if (!target || machines.has(keyOf(target))) continue
    machines.set(keyOf(target), {
      target,
      ...(isStr(m.name) ? { name: m.name } : {}),
      workspaces: objects(m.workspaces).flatMap((w) => isStr(w.id) && isStr(w.root)
        ? [{ id: w.id, root: w.root, name: isStr(w.name) ? w.name : w.root, lastOpenedAt: isNum(w.lastOpenedAt) ? w.lastOpenedAt : 0 }]
        : []),
    })
  }
  return { machines: [...machines.values()], order: strings(raw.order), hidden: strings(raw.hidden) }
}
