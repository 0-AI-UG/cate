// The machine's workspaces: the list people added to, and those open now. A
// workspace opens when a client opens a channel to it and closes once nobody
// is in it and nothing holds it. What a workspace is made of is the factory's
// business (`openWorkspace`, the composition root); one that fails to open,
// serve or close never reaches another workspace or the machine.

import { promises as fs } from 'node:fs'
import path from 'node:path'
import type { Logger } from '@kernel/log/contract'
import { RpcError, type DeviceInfo, type Frame, type FramePort } from '@kernel/rpc/contract'
import type { ConnectionInfo, RpcServer } from '@kernel/rpc/runtime'
import type { JsonStateFile } from '@kernel/state/node'
import { RUNTIME_STOP_DEADLINE_MS, workspaceIdFromRoot } from '../../data/contract'
import { canonicalRoot, isInside } from '../../data/node'
import type { LeaveOutcome, NestedRefusal, WorkspaceEntry } from '../contract'
import type { BusyRegistry } from './busy'
import { createKeepRunning, type KeepRunning, type KeepRunningClient } from './keepRunning'
import { createLifetime, type Lifetime, type LifetimeOptions } from './lifetime'
import type { ListedWorkspace, WorkspacesFile } from './workspacesFile'

/** Why a workspace closes: someone closed it, nobody was left, its opening
 *  failed, or the daemon stops. */
type WorkspaceCloseReason = 'closed' | 'idle' | 'failed' | 'machine'

export interface OpenWorkspace {
  rpc: RpcServer
  busy: BusyRegistry
  /** A program runs in one of its terminals. */
  programs(): boolean
  /** Its clients, as presence knows them. */
  clients(): readonly KeepRunningClient[]
  /** Restores it; served after. */
  start(): Promise<void>
  /** Ends what it runs and writes its files; its channels are closed. */
  close(): Promise<void>
}

export interface WorkspacesDeps {
  file: JsonStateFile<WorkspacesFile>
  openWorkspace(workspace: ListedWorkspace): Promise<OpenWorkspace>
  /** The machine never sleeps: its workspaces stay open while a program runs in
   *  them. */
  server: boolean
  /** Something of the machine holds every open workspace (a keep-awake
   *  request). */
  held(): boolean
  /** A workspace opened, closed, or its clients changed. */
  onChange?(): void
  log: Logger
  lifetime?: LifetimeOptions
  /** How long whoever closes a workspace waits for it. */
  closeDeadlineMs?: number
}

export interface Workspaces {
  list(): WorkspaceEntry[]
  /** The list now, and after every change. */
  watch(listener: (list: WorkspaceEntry[]) => void): () => void
  add(root: string): Promise<{ id: string }>
  rename(id: string, name: string): void
  remove(id: string, stop: boolean): Promise<void>
  /** Closes it for everyone; resolves once it is closed, or stuck in it. */
  close(id: string): Promise<void>
  closeAll(): Promise<void>
  /** What leaving would do for `device` (its public key); without `id`,
   *  leaving every workspace it is in. */
  whenLeft(device: string, id?: string): LeaveOutcome
  /** Serves a channel a connection opened, opening the workspace for it. */
  serve(id: string, channel: FramePort): void
  /** Workspaces that are open, opening or closing. */
  openCount(): number
  /** Work runs in one of them. */
  busy(): boolean
  /** One of them is kept going (`createKeepRunning`). */
  keepsRunning(): boolean
  /** Every client in a workspace. */
  clients(): ConnectionInfo[]
  /** Re-checks what holds them, after a setting changed. */
  check(): void
}

interface Opened {
  /** Settles with `start`. */
  started: Promise<void>
  /** `started`, and what a failed opening left is closed again. */
  opening: Promise<void>
  workspace: OpenWorkspace | null
  keepsRunning: KeepRunning
  lifetime: Lifetime | null
  leftOnPurpose: boolean
  /** Set while it closes; settles at the close deadline at the latest. */
  closing: Promise<void> | null
}

/** Running work has no change event; while someone watches, it is re-read. */
const WORK_POLL_MS = 2_000

export function createWorkspaces(deps: WorkspacesDeps): Workspaces {
  const { log } = deps
  const opened = new Map<string, Opened>()
  /** Being taken off the list: not opened again. */
  const removing = new Set<string>()
  const watchers = new Set<(list: WorkspaceEntry[]) => void>()
  let lastEmitted = ''
  let poll: ReturnType<typeof setInterval> | null = null
  let stopped = false

  const listed = () => deps.file.get().workspaces
  const find = (id: string): ListedWorkspace => {
    const workspace = listed().find((w) => w.id === id)
    if (!workspace) throw notListed()
    return workspace
  }
  const nameOf = (id: string) => listed().find((w) => w.id === id)?.name ?? id
  const stillClosing = (id: string) => new RpcError('rejected', `${nameOf(id)} is still closing. Try again in a moment.`)
  const patch = (id: string, change: Partial<ListedWorkspace>) => deps.file.update((file) => ({
    workspaces: file.workspaces.map((w) => (w.id === id ? { ...w, ...change } : w)),
  }))

  const clientsOf = (state: Opened | undefined) =>
    state?.workspace?.rpc.connections().filter((c) => c.client !== null) ?? []

  const list = (): WorkspaceEntry[] => listed().map((w) => {
    const state = opened.get(w.id)
    const devices = new Map<string, DeviceInfo>()
    for (const { client } of clientsOf(state)) if (client!.device.publicKey) devices.set(client!.device.publicKey, client!.device)
    return { ...w, open: opened.has(w.id), work: state?.workspace?.busy.list() ?? [], devices: [...devices.values()] }
  })

  const emit = () => {
    if (watchers.size === 0) return
    const now = list()
    const json = JSON.stringify(now)
    if (json === lastEmitted) return
    lastEmitted = json
    for (const watcher of [...watchers]) watcher(now)
  }
  const changed = () => {
    emit()
    deps.onChange?.()
  }

  /** Refuses a folder that contains an open workspace or lies in one: both
   *  would write the same agent hook files and watch the same tree. */
  const refuseNested = (root: string) => {
    for (const other of listed()) {
      if (!opened.has(other.id) || other.root === root) continue
      const inside = isInside(other.root, root)
      if (!inside && !isInside(root, other.root)) continue
      throw new RpcError('rejected', inside
        ? `${root} is inside the workspace ${other.root}, which is already open. Only one of them can be open at a time.`
        : `${root} contains the workspace ${other.root}, which is already open. Only one of them can be open at a time.`,
      { nested: { id: other.id, root: other.root, inside } } satisfies NestedRefusal)
    }
  }

  const start = async (state: Opened, entry: ListedWorkspace): Promise<void> => {
    const isFolder = await fs.stat(entry.root).then((stat) => stat.isDirectory(), () => false)
    if (!isFolder) throw new RpcError('gone', `The folder ${entry.root} does not exist.`)
    const workspace = await deps.openWorkspace(entry)
    state.workspace = workspace
    await workspace.start()
    state.keepsRunning = createKeepRunning({ server: deps.server, work: workspace.busy, programs: workspace.programs, clients: workspace.clients })
    workspace.rpc.lifecycle.onClientConnected(() => {
      state.leftOnPurpose = false
      state.lifetime?.check()
      changed()
    })
    workspace.rpc.lifecycle.onClientGone((_client, onPurpose) => {
      state.leftOnPurpose = onPurpose
      state.lifetime?.check()
      changed()
    })
    state.lifetime = createLifetime({
      ...deps.lifetime,
      users: () => clientsOf(state).length,
      held: () => state.keepsRunning.now() || deps.held(),
      leftOnPurpose: () => state.leftOnPurpose,
      stop: () => void close(entry.id, 'idle'),
    })
    patch(entry.id, { lastOpenedAt: Date.now() })
    log.info('opened %s as %s', entry.root, entry.id)
  }

  /** The open workspace, opened if it is closed. Null when `wanted` no longer
   *  holds by the time it would open. */
  const open = async (id: string, wanted: () => boolean): Promise<Opened | null> => {
    // One that is closing is opened again once it is closed.
    for (let state = opened.get(id); state; state = opened.get(id)) {
      if (!state.closing) {
        await state.opening
        return state
      }
      await state.closing
      if (opened.get(id) === state) throw stillClosing(id)
    }
    if (!wanted()) return null
    if (stopped) throw new RpcError('gone', 'This machine is stopping Cate.')
    if (removing.has(id)) throw notListed()
    const entry = find(id)
    refuseNested(entry.root)
    const started = Promise.withResolvers<void>()
    const state: Opened = {
      started: started.promise,
      opening: started.promise.then(changed, async (err: Error) => {
        log.error('could not open %s: %O', entry.root, err)
        await close(id, 'failed')
        throw err
      }),
      workspace: null,
      keepsRunning: { now: () => false, without: () => false },
      lifetime: null,
      leftOnPurpose: false,
      closing: null,
    }
    opened.set(id, state)
    start(state, entry).then(started.resolve, started.reject)
    changed()
    await state.opening
    return state
  }

  /** Resolves once it is closed, or at the deadline: whoever asked waits no
   *  longer, but it stays open, and its folder taken, until it did close. */
  const close = (id: string, reason: WorkspaceCloseReason): Promise<void> => {
    const state = opened.get(id)
    if (!state) return Promise.resolve()
    if (state.closing) return state.closing
    const name = nameOf(id)
    const closed = (async () => {
      await state.started.catch(() => {})
      state.lifetime?.dispose()
      if (!state.workspace) return
      log.info('closing %s (%s)', name, reason)
      state.workspace.rpc.close(reason, reason === 'closed' ? wasClosed(name) : undefined)
      await state.workspace.close()
    })()
      .catch((err: Error) => log.error('closing %s failed: %O', name, err))
      .then(() => {
        opened.delete(id)
        changed()
      })
    const deadline = deps.closeDeadlineMs ?? RUNTIME_STOP_DEADLINE_MS
    let timer: ReturnType<typeof setTimeout> | undefined
    state.closing = Promise.race([closed, new Promise<void>((resolve) => {
      timer = setTimeout(() => {
        log.error('%s did not close within %d ms; still waiting for it', name, deadline)
        resolve()
      }, deadline)
    })])
    void closed.finally(() => clearTimeout(timer))
    return state.closing
  }

  const leaving = (state: Opened | undefined, device: string): LeaveOutcome => {
    const others = clientsOf(state).filter((c) => c.client!.device.publicKey !== device)
    return {
      stops: !!state && others.length === 0 && !state.keepsRunning.without(device) && !deps.held(),
      otherDevices: [...new Set(others.map((c) => c.client!.device.name).filter(Boolean))],
      work: state?.workspace?.busy.list(['commands']) ?? [],
    }
  }

  return {
    list,
    watch(listener) {
      if (watchers.size === 0) {
        lastEmitted = JSON.stringify(list())
        poll = setInterval(emit, WORK_POLL_MS)
        poll.unref()
      }
      watchers.add(listener)
      listener(list())
      return () => {
        watchers.delete(listener)
        if (watchers.size === 0 && poll) clearInterval(poll)
      }
    },
    async add(folder) {
      const root = await canonicalRoot(folder).catch(() => null)
      if (!root || !(await fs.stat(root)).isDirectory()) throw new RpcError('rejected', `${folder} is not a folder`)
      const id = workspaceIdFromRoot(root)
      refuseNested(root)
      if (!listed().some((w) => w.id === id)) {
        deps.file.update((file) => ({ workspaces: [...file.workspaces, { id, root, name: path.basename(root) || root, lastOpenedAt: 0 }] }))
        changed()
      }
      return { id }
    },
    rename(id, name) {
      find(id)
      if (typeof name !== 'string' || !name.trim()) throw new RpcError('rejected', 'A workspace needs a name')
      patch(id, { name: name.trim() })
      changed()
    },
    async remove(id, stop) {
      const { name } = find(id)
      if (opened.has(id) && !stop) throw new RpcError('dirty', `${name} is open`)
      removing.add(id)
      try {
        await close(id, 'closed')
        if (opened.has(id)) throw stillClosing(id)
        deps.file.update((file) => ({ workspaces: file.workspaces.filter((w) => w.id !== id) }))
      } finally {
        removing.delete(id)
      }
      changed()
    },
    close: (id) => close(id, 'closed'),
    async closeAll() {
      stopped = true
      await Promise.all([...opened.keys()].map((id) => close(id, 'machine')))
    },
    whenLeft(device, id) {
      if (id !== undefined) return leaving(opened.get(id), device)
      const mine = [...opened.values()].filter((state) => clientsOf(state).some((c) => c.client!.device.publicKey === device))
      const outcomes = mine.map((state) => leaving(state, device))
      return {
        stops: outcomes.some((o) => o.stops),
        otherDevices: [...new Set(outcomes.flatMap((o) => o.otherDevices))],
        work: outcomes.filter((o) => o.stops).flatMap((o) => o.work),
      }
    },
    serve(id, channel) {
      void (async () => {
        let port = channel
        let ended = false
        // Until it is served: a client that left meanwhile counts as one that
        // was in it.
        channel.onClose((_reason, end) => {
          ended = true
          const state = opened.get(id)
          if (state) state.leftOnPurpose = end !== undefined
        })
        const current = opened.get(id)
        if (!current || current.closing) {
          // A caller's token died with the workspace that made it: do not
          // open one only to refuse it.
          const [first, held] = await firstFrame(channel)
          if (first.kind === 'msg' && first.msg.t === 'hello' && first.msg.caller) throw new RpcError('rejected', 'unknown or revoked cate token')
          port = held
        }
        const state = await open(id, () => !ended)
        if (state?.closing) throw wasClosed(nameOf(id))
        if (ended) state?.lifetime?.check()
        else state?.workspace?.rpc.serve(port)
      })().catch((err: Error) => channel.close(undefined, err))
    },
    openCount: () => opened.size,
    // One that closes has ended its work only once it is closed.
    busy: () => [...opened.values()].some((state) => state.closing !== null || state.workspace?.busy.busy()),
    keepsRunning: () => [...opened.values()].some((state) => state.keepsRunning.now()),
    clients: () => [...opened.values()].flatMap(clientsOf),
    check() {
      for (const state of opened.values()) state.lifetime?.check()
    },
  }
}

const notListed = () => new RpcError('gone', 'This workspace is not on this machine.')
const wasClosed = (name: string) => new RpcError('gone', `${name} was closed.`)

/** The first frame of `port`, and the port with that frame still to come. */
function firstFrame(port: FramePort): Promise<[Frame, FramePort]> {
  return new Promise((resolve) => {
    const held: Frame[] = []
    port.onFrame((frame) => {
      if (held.push(frame) > 1) return
      resolve([frame, {
        send: (out) => port.send(out),
        close: (reason, error) => port.close(reason, error),
        onClose: (listener) => port.onClose(listener),
        onFrame(listener) {
          port.onFrame(listener)
          held.splice(0).forEach(listener)
        },
      }])
    })
  })
}
