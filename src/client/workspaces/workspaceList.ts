// Device-local workspace history and sidebar membership. Closing retains a
// workspace and its paired access for reopening; forgetting removes both.

import type { DeviceStore } from '@kernel/state/contract'
import type { WorkspaceConnection, WorkspaceConnections, ConnectionTarget } from '@client/connections'
import type { NetworkEndpoint } from '@runtime/transports/contract'
import { isMachine, machineKey, machineLabel, type Machine } from '@runtime/daemon/contract'
import { KnownRuntimes } from '@runtime/pairing/client'

export const WORKSPACES_DOCUMENT = 'workspaces'

export interface LocalWorkspace {
  kind: 'local'
  id: string
  root: string
  name: string
  lastOpenedAt: number
}

export interface MachineWorkspace {
  kind: 'machine'
  id: string
  machine: Machine
  root: string
  name: string
  lastOpenedAt: number
}

export interface PairedWorkspace {
  kind: 'paired'
  id: string
  runtimeId: string
  name: string
  endpoints: NetworkEndpoint[]
  /** The runtime's machine, learned on connect; absent until then. */
  machineName?: string
  pairedAt: number
  lastOpenedAt: number | null
}

export type WorkspaceEntry = LocalWorkspace | MachineWorkspace | PairedWorkspace

interface WorkspacesFile {
  local: Omit<LocalWorkspace, 'kind' | 'id'>[]
  machine: Omit<MachineWorkspace, 'kind' | 'id'>[]
  paired: Omit<PairedWorkspace, 'kind' | 'id'>[]
  /** Sidebar order by workspace id (a new one joins last); entries not
   *  named (a hand edit) follow, newest first. */
  order: string[]
  /** Remembered workspaces currently absent from the sidebar. */
  closed: string[]
}

export interface WorkspaceListSnapshot {
  /** In sidebar order. */
  entries: readonly WorkspaceEntry[]
  /** Ids of the workspaces connected in this client. */
  open: readonly string[]
}

export const localWorkspaceId = (root: string) => `local:${root}`
/** The root of a local workspace id, or null for another kind. */
export const localRootOf = (id: string): string | null => id.startsWith('local:') ? id.slice('local:'.length) : null
export const machineWorkspaceId = (machine: Machine, root: string) => `machine:${machineKey(machine)}:${root}`
export const pairedWorkspaceId = (runtimeId: string) => `paired:${runtimeId}`

export function targetOf(entry: WorkspaceEntry): ConnectionTarget {
  if (entry.kind === 'local') return { kind: 'local', root: entry.root }
  if (entry.kind === 'machine') return { kind: 'machine', machine: entry.machine, root: entry.root }
  return { kind: 'network', runtimeId: entry.runtimeId, endpoints: entry.endpoints }
}

/** Where the workspace lives, to show next to its name: its folder, with
 *  the machine when it is on another one; null for a paired workspace. */
export function workspaceLocation(entry: WorkspaceEntry): string | null {
  if (entry.kind === 'local') return entry.root
  if (entry.kind === 'machine') return `${machineLabel(entry.machine)}:${entry.root}`
  return null
}

const idOf = {
  local: (w: { root: string }) => localWorkspaceId(w.root),
  machine: (w: { machine: Machine; root: string }) => machineWorkspaceId(w.machine, w.root),
  paired: (w: { runtimeId: string }) => pairedWorkspaceId(w.runtimeId),
}

export interface WorkspaceListOptions {
  store: DeviceStore
  connections: WorkspaceConnections
  now?: () => number
}

export class WorkspaceList {
  readonly known: KnownRuntimes
  private readonly store: DeviceStore
  private readonly connections: WorkspaceConnections
  private readonly now: () => number
  private file: WorkspacesFile = { local: [], machine: [], paired: [], order: [], closed: [] }
  private recent: readonly WorkspaceEntry[] = []
  private snapshot: WorkspaceListSnapshot = { entries: [], open: [] }
  private readonly listeners = new Set<() => void>()
  private readonly stops: (() => void)[] = []

  constructor(opts: WorkspaceListOptions) {
    this.store = opts.store
    this.connections = opts.connections
    this.now = opts.now ?? Date.now
    this.known = new KnownRuntimes(opts.store, this.now)
    this.stops.push(opts.connections.subscribe(() => this.refresh()))
  }

  /** Reads the file and follows outside edits to it. */
  async load(): Promise<void> {
    this.file = normalize(await this.store.get(WORKSPACES_DOCUMENT))
    this.stops.push(this.store.subscribe(WORKSPACES_DOCUMENT, (value) => {
      this.file = normalize(value)
      this.refresh()
      // Closed elsewhere (another window, a hand edit): left here too.
      for (const id of this.snapshot.open) if (!this.get(id)) void this.connections.leave(id)
    }))
    this.refresh()
  }

  getSnapshot = (): WorkspaceListSnapshot => this.snapshot

  /** All remembered workspaces, including closed ones, newest first. */
  getRecentSnapshot = (): readonly WorkspaceEntry[] => this.recent

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    return () => { this.listeners.delete(listener) }
  }

  get(id: string): WorkspaceEntry | undefined {
    return this.snapshot.entries.find((e) => e.id === id)
  }

  /** Adds a local workspace to the list (or refreshes it) as just opened. */
  async addLocal(root: string, name = basename(root)): Promise<LocalWorkspace> {
    const lastOpenedAt = this.now()
    const rest = this.file.local.filter((w) => w.root !== root)
    this.file = { ...this.file, local: [{ root, name, lastOpenedAt }, ...rest], order: this.joined(localWorkspaceId(root)), closed: this.file.closed.filter((id) => id !== localWorkspaceId(root)) }
    await this.save()
    return this.get(localWorkspaceId(root)) as LocalWorkspace
  }

  /** Adds a workspace on a machine this device runs commands on (or
   *  refreshes it) as just opened. */
  async addMachine(machine: Machine, root: string, name = basename(root)): Promise<MachineWorkspace> {
    const id = machineWorkspaceId(machine, root)
    const lastOpenedAt = this.now()
    const rest = this.file.machine.filter((w) => idOf.machine(w) !== id)
    this.file = { ...this.file, machine: [{ machine, root, name, lastOpenedAt }, ...rest], order: this.joined(id), closed: this.file.closed.filter((closed) => closed !== id) }
    await this.save()
    return this.get(id) as MachineWorkspace
  }

  /** Adds the folder `root` on the machine of workspace `id` (this device,
   *  or a machine it runs commands on) as just opened; undefined for a
   *  paired workspace, whose machine this device cannot open folders on. */
  async addBeside(id: string, root: string): Promise<WorkspaceEntry | undefined> {
    const entry = this.get(id) ?? this.recent.find((w) => w.id === id)
    if (entry?.kind === 'local') return this.addLocal(root)
    if (entry?.kind === 'machine') return this.addMachine(entry.machine, root)
    return undefined
  }

  /** Adds a workspace this device just paired with and pins its key. */
  async addPaired(opts: { runtimeId: string; name: string; endpoints: NetworkEndpoint[]; publicKey: Uint8Array }): Promise<PairedWorkspace> {
    await this.known.pin(opts.runtimeId, opts.publicKey)
    const rest = this.file.paired.filter((w) => w.runtimeId !== opts.runtimeId)
    const entry = { runtimeId: opts.runtimeId, name: opts.name, endpoints: opts.endpoints, pairedAt: this.now(), lastOpenedAt: null }
    this.file = { ...this.file, paired: [...rest, entry], order: this.joined(pairedWorkspaceId(opts.runtimeId)), closed: this.file.closed.filter((id) => id !== pairedWorkspaceId(opts.runtimeId)) }
    await this.save()
    return this.get(pairedWorkspaceId(opts.runtimeId)) as PairedWorkspace
  }

  async rename(id: string, name: string): Promise<void> {
    this.file = {
      ...this.file,
      local: this.file.local.map((w) => (idOf.local(w) === id ? { ...w, name } : w)),
      machine: this.file.machine.map((w) => (idOf.machine(w) === id ? { ...w, name } : w)),
      paired: this.file.paired.map((w) => (idOf.paired(w) === id ? { ...w, name } : w)),
    }
    await this.save()
  }

  /** Opens the workspace's connection and marks it opened. */
  async open(id: string): Promise<WorkspaceConnection> {
    const entry = this.get(id) ?? await this.restore(id)
    if (!entry) throw new Error(`Unknown workspace ${id}`)
    const fresh = !this.connections.get(id)
    const connection = this.connections.open(id, targetOf(entry))
    if (fresh && entry.kind === 'paired') this.followEndpoints(connection, entry.runtimeId)
    const lastOpenedAt = this.now()
    this.file = {
      ...this.file,
      local: this.file.local.map((w) => (idOf.local(w) === id ? { ...w, lastOpenedAt } : w)),
      machine: this.file.machine.map((w) => (idOf.machine(w) === id ? { ...w, lastOpenedAt } : w)),
      paired: this.file.paired.map((w) => (idOf.paired(w) === id ? { ...w, lastOpenedAt } : w)),
    }
    await this.save()
    return connection
  }

  /** Reconnects the sidebar to already running, trusted workspaces without
   *  treating observation as an open in device history. */
  observeExisting(): void {
    for (const entry of this.snapshot.entries) {
      void this.connections.observe(entry.id, targetOf(entry), async (connection) =>
        (await connection.runtime.workspace.getTrust()).trusted && this.get(entry.id) !== undefined)
    }
  }

  /** Keeps a paired workspace's addresses and machine name current: on
   *  every connect the runtime says where it is reachable now (for the next
   *  dial and the next launch) and which machine it is on. */
  private followEndpoints(connection: WorkspaceConnection, runtimeId: string): void {
    let asked = false
    connection.subscribe(() => {
      if (connection.state.kind !== 'connected') { asked = false; return }
      if (asked) return
      asked = true
      connection.runtime.runtime.info().then(async (info) => {
        const current = this.file.paired.find((w) => w.runtimeId === runtimeId)
        if (!current) return
        const endpoints = info.endpoints?.length && JSON.stringify(info.endpoints) !== JSON.stringify(current.endpoints) ? info.endpoints : null
        const machineName = info.machineName && info.machineName !== current.machineName ? info.machineName : null
        if (!endpoints && !machineName) return
        if (endpoints) connection.retarget({ kind: 'network', runtimeId, endpoints })
        const next = { ...current, ...(endpoints ? { endpoints } : {}), ...(machineName ? { machineName } : {}) }
        this.file = { ...this.file, paired: this.file.paired.map((w) => (w.runtimeId === runtimeId ? next : w)) }
        await this.save()
      }).catch(() => { /* asked again on the next connect */ })
    })
  }

  /** Closes the workspace's connection; it stays in the list (to
   *  reconnect, or when another client of this device still shows it). */
  disconnect(id: string): void {
    this.connections.close(id)
  }

  /** Restores a remembered workspace to the sidebar without connecting. */
  async restore(id: string): Promise<WorkspaceEntry | undefined> {
    const entry = this.recent.find((workspace) => workspace.id === id)
    if (!entry || this.get(id)) return entry
    this.file = { ...this.file, closed: this.file.closed.filter((closed) => closed !== id), order: this.joined(id) }
    await this.save()
    return this.get(id)
  }

  /** Closes this device's workspace while retaining history and paired
   *  access. The device leaves its runtime on purpose, which then follows
   *  `keepRunningWhile` (by default it stops when nobody else uses it). */
  async close(id: string): Promise<void> {
    const leaving = this.connections.leave(id)
    if (!this.get(id)) { await leaving; return }
    this.file = { ...this.file, closed: [...new Set([...this.file.closed, id])], order: this.file.order.filter((entry) => entry !== id) }
    await Promise.all([leaving, this.save()])
  }

  /** Removes a workspace from history and forgets any pinned paired access. */
  async forget(id: string): Promise<void> {
    const entry = this.recent.find((workspace) => workspace.id === id)
    if (!entry) return
    await this.connections.leave(id)
    if (entry.kind === 'paired') await this.known.forget(entry.runtimeId)
    this.file = {
      ...this.file,
      local: this.file.local.filter((w) => idOf.local(w) !== id),
      machine: this.file.machine.filter((w) => idOf.machine(w) !== id),
      paired: this.file.paired.filter((w) => idOf.paired(w) !== id),
      closed: this.file.closed.filter((closed) => closed !== id),
    }
    await this.save()
  }

  /** The sidebar order as shown, with `id` last unless it is listed
   *  already: entries the file did not rank keep their place. */
  private joined(id: string): string[] {
    const shown = this.snapshot.entries.map((e) => e.id)
    return shown.includes(id) ? shown : [...shown, id]
  }

  /** Sets the sidebar order. */
  async reorder(ids: readonly string[]): Promise<void> {
    this.file = { ...this.file, order: [...new Set(ids)] }
    await this.save()
  }

  dispose(): void {
    for (const stop of this.stops.splice(0)) stop()
    this.listeners.clear()
  }

  private async save(): Promise<void> {
    const known = new Set(entriesOf(this.file).map((e) => e.id))
    this.file = { ...this.file, order: this.file.order.filter((id) => known.has(id)) }
    this.refresh()
    await this.store.set(WORKSPACES_DOCUMENT, this.file)
  }

  private refresh(): void {
    const all = entriesOf(this.file)
    this.recent = [...all].sort((a, b) => recency(b) - recency(a))
    const closed = new Set(this.file.closed)
    const entries = sortEntries(all.filter((entry) => !closed.has(entry.id)), this.file.order)
    const open = this.connections.getSnapshot().map((c) => c.workspaceId)
    this.snapshot = { entries, open }
    for (const listener of [...this.listeners]) {
      try { listener() } catch { /* isolate listeners */ }
    }
  }
}

function entriesOf(file: WorkspacesFile): WorkspaceEntry[] {
  return [
    ...file.local.map((w): LocalWorkspace => ({ kind: 'local', id: localWorkspaceId(w.root), ...w })),
    ...file.machine.map((w): MachineWorkspace => ({ kind: 'machine', id: idOf.machine(w), ...w })),
    ...file.paired.map((w): PairedWorkspace => ({ kind: 'paired', id: pairedWorkspaceId(w.runtimeId), ...w })),
  ]
}

const recency = (entry: WorkspaceEntry): number => entry.lastOpenedAt ?? (entry.kind === 'paired' ? entry.pairedAt : 0)

function sortEntries(entries: WorkspaceEntry[], order: readonly string[]): WorkspaceEntry[] {
  const rank = new Map(order.map((id, i) => [id, i]))
  return [...entries].sort((a, b) => {
    const ra = rank.get(a.id)
    const rb = rank.get(b.id)
    if (ra !== undefined && rb !== undefined) return ra - rb
    if (ra !== undefined) return -1
    if (rb !== undefined) return 1
    return recency(b) - recency(a)
  })
}

function basename(root: string): string {
  const parts = root.split(/[\\/]+/).filter(Boolean)
  return parts[parts.length - 1] ?? root
}

const isStr = (v: unknown): v is string => typeof v === 'string' && v.length > 0
const isNum = (v: unknown): v is number => typeof v === 'number' && Number.isFinite(v)

function normalizeEndpoint(value: unknown): NetworkEndpoint | null {
  const e = value as Partial<{ kind: string; address: unknown; port: unknown }> | null
  if (!e || typeof e !== 'object') return null
  if (e.kind === 'connect') return { kind: 'connect' }
  if (e.kind === 'lan' && isStr(e.address) && isNum(e.port)) return { kind: 'lan', address: e.address, port: e.port }
  return null
}

/** Keeps the well-formed parts of a hand-edited or missing file. */
function normalize(value: unknown): WorkspacesFile {
  const raw = (value && typeof value === 'object' ? value : {}) as Partial<Record<keyof WorkspacesFile, unknown>>
  const list = (v: unknown): Record<string, unknown>[] =>
    Array.isArray(v) ? v.filter((x): x is Record<string, unknown> => !!x && typeof x === 'object') : []
  const local: WorkspacesFile['local'] = []
  for (const w of list(raw.local)) {
    if (!isStr(w.root) || local.some((l) => l.root === w.root)) continue
    local.push({ root: w.root, name: isStr(w.name) ? w.name : basename(w.root), lastOpenedAt: isNum(w.lastOpenedAt) ? w.lastOpenedAt : 0 })
  }
  const machine: WorkspacesFile['machine'] = []
  for (const w of list(raw.machine)) {
    if (!isStr(w.root) || !isMachine(w.machine)) continue
    const id = machineWorkspaceId(w.machine, w.root)
    if (machine.some((m) => idOf.machine(m) === id)) continue
    machine.push({ machine: w.machine, root: w.root, name: isStr(w.name) ? w.name : basename(w.root), lastOpenedAt: isNum(w.lastOpenedAt) ? w.lastOpenedAt : 0 })
  }
  const paired: WorkspacesFile['paired'] = []
  for (const w of list(raw.paired)) {
    if (!isStr(w.runtimeId) || paired.some((p) => p.runtimeId === w.runtimeId)) continue
    paired.push({
      runtimeId: w.runtimeId,
      name: isStr(w.name) ? w.name : w.runtimeId,
      endpoints: Array.isArray(w.endpoints) ? w.endpoints.map(normalizeEndpoint).filter((e): e is NetworkEndpoint => e !== null) : [],
      ...(isStr(w.machineName) ? { machineName: w.machineName } : {}),
      pairedAt: isNum(w.pairedAt) ? w.pairedAt : 0,
      lastOpenedAt: isNum(w.lastOpenedAt) ? w.lastOpenedAt : null,
    })
  }
  const order = Array.isArray(raw.order) ? [...new Set(raw.order.filter(isStr))] : []
  const closed = Array.isArray(raw.closed) ? [...new Set(raw.closed.filter(isStr))] : []
  return { local, machine, paired, order, closed }
}
