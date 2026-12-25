// A machine in memory: its channel serves `runtime` and `workspaces` over a
// list the test holds, and each workspace is an RpcServer the test gives.

import { linkOver, RpcError, type ByteDuplex, type FramePort } from '@kernel/rpc/contract'
import { RpcServer, type StreamSink } from '@kernel/rpc/runtime'
import { createLifecycleBus } from '@kernel/lifecycle/contract'
import { runtimeCapability, type RuntimeLifecycleEvent, type RuntimeStatus } from '@runtime/daemon/contract'
import { workspacesCapability, type LeaveOutcome, type WorkspaceEntry } from '@runtime/workspaces/contract'
import { workspaceCapability } from '@workspace/lifecycle/contract/capability'
import { duplexPair } from './duplexPair'

export interface FakeMachineOptions {
  version?: string
  compatibilityVersion?: number
  build?: string
  /** Refuses every client's hello. */
  refuse?: () => RpcError | null
  info?: Partial<RuntimeStatus>
}

export class FakeMachine {
  readonly server: RpcServer
  /** The workspaces it serves, by id; an error refuses the channel. */
  readonly workspaces = new Map<string, RpcServer | RpcError>()
  /** What `workspaces.watch` says; change it with `setList`. */
  list: WorkspaceEntry[] = []
  /** Ids of every workspace channel opened, and of those the client left on
   *  purpose, in order. */
  readonly opened: string[] = []
  readonly left: string[] = []
  readonly helloClientIds: string[] = []
  /** The next dials fail. */
  down = false
  /** It answers `runtime.info`. */
  answers = true
  dials = 0
  info: Partial<RuntimeStatus>
  /** What `whenLeft` says by workspace id. */
  readonly outcomes = new Map<string, LeaveOutcome>()
  private readonly watchers = new Set<StreamSink<WorkspaceEntry[]>>()
  private readonly lifecycle = new Set<StreamSink<RuntimeLifecycleEvent>>()
  private readonly pipes: ByteDuplex[] = []

  constructor(opts: FakeMachineOptions = {}) {
    this.info = { machineId: 'm1', machineName: 'studio', endpoints: [], clients: [], ...opts.info }
    this.server = new RpcServer({
      lifecycle: createLifecycleBus(),
      version: opts.version ?? '9.0.0',
      compatibilityVersion: opts.compatibilityVersion,
      build: opts.build,
      acceptHello: (hello) => {
        if (hello.client) this.helloClientIds.push(hello.client.clientId)
        const refusal = opts.refuse?.()
        if (refusal) throw refusal
      },
    })
    const unused = () => { throw new Error('not part of this fake') }
    this.server.register(runtimeCapability, {
      info: () => this.answers ? this.info as RuntimeStatus : new Promise<never>(() => {}),
      stop: unused, update: unused, updateProgress: () => null, perf: unused,
      clients: (_params, sink, _ctx) => { sink.emit(this.info.clients ?? []) },
      lifecycle: (_params, sink, _ctx) => { this.lifecycle.add(sink); return () => { this.lifecycle.delete(sink) } },
    })
    const change = (id: string, patch: Partial<WorkspaceEntry>) => this.setList(this.list.map((w) => (w.id === id ? { ...w, ...patch } : w)))
    this.server.register(workspacesCapability, {
      add: ({ root }) => {
        const known = this.list.find((w) => w.root === root)
        if (known) return { id: known.id }
        const entry = fakeEntry(`w${this.list.length + 1}`, root)
        this.setList([...this.list, entry])
        return { id: entry.id }
      },
      rename: ({ id, name }) => change(id, { name }),
      remove: ({ id, stop }) => {
        if (this.list.find((w) => w.id === id)?.open && !stop) throw new RpcError('dirty', 'open')
        this.close(id)
        this.setList(this.list.filter((w) => w.id !== id))
      },
      close: ({ id }) => {
        this.close(id)
        change(id, { open: false, work: [] })
      },
      whenLeft: ({ id }) => this.outcomes.get(id!) ?? { stops: true, otherDevices: [], work: this.list.find((w) => w.id === id)?.work ?? [] },
      listFolders: unused,
      createFolder: unused,
      watch: (_params, sink, _ctx) => {
        this.watchers.add(sink)
        sink.emit(this.list)
        return () => { this.watchers.delete(sink) }
      },
    })
  }

  setList(list: WorkspaceEntry[]): void {
    this.list = list
    for (const sink of this.watchers) sink.emit(list)
  }

  /** Closes the workspace for everyone. */
  close(id: string): void {
    const workspace = this.workspaces.get(id)
    if (workspace instanceof RpcServer) workspace.close('closed', new RpcError('gone', `${id} was closed.`))
  }

  /** Says why it goes away; the drop is the test's. */
  announceStop(reason: RuntimeLifecycleEvent['reason']): void {
    for (const sink of this.lifecycle) sink.emit({ kind: 'stopping', reason })
  }

  /** The client's end of a new connection. */
  dial = async (mode: 'stream' | 'message' = 'stream'): Promise<ByteDuplex> => {
    this.dials++
    if (this.down) throw new Error('ECONNREFUSED')
    const [client, server] = duplexPair()
    this.pipes.push(server)
    const link = linkOver(server, mode, (id, channel) => this.serve(id, channel))
    this.server.serve(link.machine)
    return client
  }

  dropAll(): void {
    for (const pipe of this.pipes.splice(0)) pipe.close('dropped')
  }

  private serve(id: string, channel: FramePort): void {
    this.opened.push(id)
    const workspace = this.workspaces.get(id) ?? new RpcError('gone', 'This workspace is not on this machine.')
    if (workspace instanceof RpcError) {
      channel.close(undefined, workspace)
      return
    }
    workspace.serve({
      send: (frame) => channel.send(frame),
      onFrame: (listener) => channel.onFrame(listener),
      close: (reason, error) => channel.close(reason, error),
      onClose: (listener) => channel.onClose((reason, end) => {
        if (end) this.left.push(id)
        listener(reason, end)
      }),
    })
  }
}

export function fakeEntry(id: string, root: string, patch: Partial<WorkspaceEntry> = {}): WorkspaceEntry {
  return { id, root, name: root.split('/').pop()!, open: false, lastOpenedAt: 0, work: [], devices: [], ...patch }
}

/** A workspace that answers `workspace.info` and its trust. */
export function fakeWorkspace(root = '/w', { trusted = true } = {}): RpcServer {
  const server = new RpcServer({ lifecycle: createLifecycleBus(), version: '9.0.0' })
  const state = { trusted, decidedAt: null }
  server.register(workspaceCapability, {
    info: () => ({ workspaceId: 'w1', root, name: 'w' }),
    getTrust: () => state,
    setTrust: (next) => Object.assign(state, next),
    watchTrust: () => {},
  })
  return server
}
