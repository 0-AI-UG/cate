// Test support: a workspace whose document runtime is an in-memory sequencer,
// attached through the real client document store and client state. Ops are
// confirmed synchronously, so a test can act and assert without waiting.

import { RpcError, channel, type ChannelState, type Subscription } from '@kernel/rpc/contract'
import { definePanel, type AnyPanelDefinition } from '@panels/framework/contract'
import {
  MAIN_WINDOW,
  applyOp,
  createDocument,
  createSequencer,
  type PanelRecord,
  type PlaceTarget,
  type DocChange,
  type DocumentEvent,
  type WorkspaceDocument,
} from '@workspace/document/contract'
import type { SessionHandle, WorkspaceConnection } from '@client/connections'
import { attachSessions, registerPanelClose, type CloseAnswer, type CloseContext, type ConnectionLookup } from '@client/host'
import {
  attachDocument,
  clientStateFor,
  documentStoreFor,
  windowLayoutsFor,
  type ClientStateStore,
  type DocumentStore,
  type WindowLayouts,
  type WindowLayoutStore,
  type WorkspaceViewsStore,
} from '@client/document'

function subscription<E>(onListen: (emit: (event: E) => void) => () => void): Subscription<E, void> {
  let stop: (() => void) | null = null
  let finish!: () => void
  const done = new Promise<void>((resolve) => { finish = resolve })
  return {
    onEvent(listener) {
      stop = onListen(listener)
      return () => { stop?.() }
    },
    onBytes: () => () => {},
    write: () => {},
    ack: () => {},
    done,
    cancel() {
      stop?.()
      finish()
    },
    async *[Symbol.asyncIterator]() { /* not used */ },
  }
}

export interface TestWorkspace {
  workspaceId: string
  document: DocumentStore
  state: ClientStateStore
  /** This client's window layouts; it arranges the main window. */
  layouts: WindowLayoutStore
  /** The runtime's confirmed document. */
  confirmed(): WorkspaceDocument
  /** Applies a change as another client would (through the runtime). */
  remote(change: DocChange): void
  /** The runtime refuses this client's next op, which already applied here. */
  refuseNext(code: 'dirty' | 'gone' | 'rejected'): void
  detach(): void
}

let remoteCounter = 0

type Sequencer = ReturnType<typeof createSequencer>
type SubmittedOp = Parameters<Sequencer['submit']>[0]

/** A workspace's document runtime: one sequencer that several attached
 *  clients (client windows) can share, each over its own connection. */
export interface TestDocumentRuntime {
  readonly doc: WorkspaceDocument
  readonly seq: number
  /** Every applied op in order; `opId.clientId` names its sender. */
  readonly applied: readonly SubmittedOp[]
  submit(op: SubmittedOp): ReturnType<Sequencer['submit']>
  listen(listener: (event: DocumentEvent) => void): () => void
}

export function createTestDocumentRuntime(doc: WorkspaceDocument = createDocument()): TestDocumentRuntime {
  const sequencer = createSequencer({ doc })
  const listeners = new Set<(event: DocumentEvent) => void>()
  const applied: SubmittedOp[] = []
  return {
    get doc() { return sequencer.doc },
    get seq() { return sequencer.seq },
    applied,
    submit(op) {
      const result = sequencer.submit(op)
      if (result.status === 'applied') {
        applied.push(op)
        for (const listener of [...listeners]) listener({ kind: 'op', seq: result.seq, op })
      }
      return result
    },
    listen(listener) {
      listener({ kind: 'doc', seq: sequencer.seq, epoch: sequencer.epoch, startSeq: 0, doc: sequencer.doc })
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
  }
}

/** Attaches this client to a workspace: over its own in-memory runtime made
 *  from `doc`, or over a shared `runtime` (give each client its `clientId`).
 *  The client arranges `arrange` (the main window by default) from the
 *  window layouts `layouts`, as a desktop window does. */
export function attachTestWorkspace(
  workspaceId: string,
  doc: WorkspaceDocument | TestDocumentRuntime = createDocument(),
  clientId = `test-${workspaceId}`,
  options: { layouts?: WindowLayouts; arrange?: string[] } = {},
): TestWorkspace {
  const runtime = 'submit' in doc ? doc : createTestDocumentRuntime(doc)
  let refusal: 'dirty' | 'gone' | 'rejected' | null = null
  const connection = {
    workspaceId,
    clientId,
    identity: { nextCounter: (() => { let n = 0; return () => ++n })() },
    rpc: { onReady: () => () => {} },
    runtime: {
      document: {
        apply: async ({ op }: { op: SubmittedOp }) => {
          if (refusal) {
            const code = refusal
            refusal = null
            throw new RpcError(code, 'refused')
          }
          const result = runtime.submit(op)
          if (result.status === 'failed') throw new RpcError(result.error.code, result.error.message)
          return result.status === 'applied' ? { status: 'applied' as const, seq: result.seq } : { status: 'duplicate' as const }
        },
        subscribe: () => subscription<DocumentEvent>((emit) => runtime.listen(emit)),
      },
      presence: { report: async () => {}, subscribe: () => ({ onEvent: () => () => {}, cancel: () => {} }) },
    },
  } as unknown as WorkspaceConnection
  const views: WorkspaceViewsStore = {
    viewports: () => ({}),
    remember: () => () => {},
    layouts: () => options.layouts ?? {},
    rememberLayouts: () => () => {},
    dispose: () => {},
  }
  const [windowId, ...others] = options.arrange ?? [MAIN_WINDOW]
  const detach = attachDocument(connection, views, windowId)
  const layouts = windowLayoutsFor(workspaceId)!
  for (const other of others) layouts.arrange(other)
  return {
    workspaceId,
    document: documentStoreFor(workspaceId)!,
    state: clientStateFor(workspaceId)!,
    layouts,
    confirmed: () => runtime.doc,
    remote(change) {
      runtime.submit({ ...change, opId: { clientId: 'other', counter: ++remoteCounter } } as SubmittedOp)
    },
    refuseNext(code) { refusal = code },
    detach,
  }
}

// --- Panel definitions for tests -----------------------------------------------------

const base = (type: string, extra: Partial<AnyPanelDefinition> = {}): AnyPanelDefinition => definePanel({
  type: type as AnyPanelDefinition['type'],
  label: type[0].toUpperCase() + type.slice(1),
  icon: 'terminal',
  defaultSize: { width: 600, height: 400 },
  minimumSize: { width: 320, height: 220 },
  dropSize: { width: 480, height: 320 },
  canLiveOnCanvas: true,
  defaultTitle: type,
  channel: channel<Record<string, never>>(),
  ...extra,
})

/** Terminal, editor, browser (a surface), canvas and surface. */
export function testPanelDefinitions(): AnyPanelDefinition[] {
  return [
    base('terminal', { switchesWorktree: true, creation: { order: 1 }, opens: ['directory'] }),
    base('editor', { icon: 'folders', switchesWorktree: true, creation: { order: 2 }, opens: ['file'], chrome: { flushTabBar: true } }),
    base('browser', { icon: 'globe', opens: ['url'], surface: { ops: {} } }),
    base('canvas', { icon: 'grid', canLiveOnCanvas: false, chrome: { floatingTabBar: true } }),
    base('surface', { icon: 'plus', placeholder: true }),
  ]
}

let seedCounter = 0

/** A document built by applying changes to an empty one; throws on a refused
 *  change so a broken fixture fails loudly. */
export function buildDocument(changes: DocChange[], doc: WorkspaceDocument = createDocument()): WorkspaceDocument {
  for (const change of changes) {
    const result = applyOp(doc, { ...change, opId: { clientId: 'seed', counter: ++seedCounter } } as Parameters<typeof applyOp>[1])
    if (result.error) throw new Error(`${change.kind}: ${result.error.message}`)
    doc = result.doc
  }
  return doc
}

export const record = (id: string, type = 'terminal', extra: Partial<PanelRecord> = {}): PanelRecord => ({
  id,
  type: type as PanelRecord['type'],
  title: id,
  fields: {},
  ...extra,
})

export const add = (id: string, at: PlaceTarget, type = 'terminal', extra: Partial<PanelRecord> = {}): DocChange => ({
  kind: 'addPanel',
  record: record(id, type, extra),
  at,
})

// --- Fake session channels ------------------------------------------------------------

export interface FakeSessions {
  connections: ConnectionLookup
  /** Open references per panel. */
  refs(panelId: string): number
  /** Publishes a snapshot of a `subject` session (the panel type) to every
   *  view of the panel. */
  publish(panelId: string, snapshot: unknown, subject: string): void
  sent: { panelId: string; op: unknown }[]
  /** Answers the ops views send (a rejection is the session's refusal). */
  answerOps(handler: (panelId: string, op: unknown) => unknown): void
}

export function fakeSessions(): FakeSessions {
  const state = new Map<string, { snapshot: ChannelState<unknown> | null; listeners: Set<() => void>; refs: number }>()
  const entry = (panelId: string) => {
    let e = state.get(panelId)
    if (!e) state.set(panelId, e = { snapshot: null, listeners: new Set(), refs: 0 })
    return e
  }
  const sent: { panelId: string; op: unknown }[] = []
  let answer: (panelId: string, op: unknown) => unknown = () => undefined
  const connection = {
    subscribeSession(panelId: string) {
      const e = entry(panelId)
      e.refs++
      let released = false
      const handle: SessionHandle = {
        panelId,
        getSnapshot: () => e.snapshot,
        subscribe: (listener) => {
          e.listeners.add(listener)
          return () => { e.listeners.delete(listener) }
        },
        send: async (op) => {
          sent.push({ panelId, op })
          return answer(panelId, op)
        },
        release: () => {
          if (released) return
          released = true
          e.refs--
        },
      }
      return handle
    },
  }
  const connections: ConnectionLookup = { get: () => connection, subscribe: () => () => {} }
  return {
    connections,
    refs: (panelId) => state.get(panelId)?.refs ?? 0,
    publish(panelId, snapshot, subject) {
      const e = entry(panelId)
      e.snapshot = { rev: (e.snapshot?.rev ?? 0) + 1, snapshot, subject }
      for (const listener of [...e.listeners]) listener()
    },
    sent,
    answerOps(handler) { answer = handler },
  }
}

export interface FakeWork {
  /** The panels that would lose work; a test changes it as it goes. */
  busy: Set<string>
  /** Asked when one such panel is all that closes. */
  ask: (context: CloseContext) => Promise<CloseAnswer>
  sessions: FakeSessions
  stop(): void
}

/** Panels of `type` with work: their sessions fail `prepareClose` while they
 *  are in `busy`. `answer` is the person's when one is asked about alone. */
export function fakeWork(busy: readonly string[], answer: CloseAnswer = 'discard', { type = 'terminal', save }: { type?: string; save?: (context: CloseContext) => Promise<boolean> } = {}): FakeWork {
  const work: FakeWork = { busy: new Set(busy), ask: async () => answer, sessions: fakeSessions(), stop: () => {} }
  work.sessions.answerOps((panelId, op) => {
    if ((op as { kind?: string }).kind === 'prepareClose' && work.busy.has(panelId)) throw new RpcError('dirty', `${panelId} is busy`)
  })
  const stops = [
    attachSessions(work.sessions.connections),
    registerPanelClose(type, { work: { noun: { one: `busy ${type}`, many: `busy ${type}s` }, ask: (context) => work.ask(context), ...(save ? { save } : {}) } }),
  ]
  work.stop = () => { for (const stop of stops) stop() }
  return work
}
