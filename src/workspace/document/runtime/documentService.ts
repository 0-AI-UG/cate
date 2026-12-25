// The runtime side of the document: holds it in memory, applies ops one
// at a time in arrival order, persists document.json through kernel/state
// with the seq and the per-client op counters (so a resend after a restart is not applied twice),
// and tells every listener about every applied op.

import fs from 'node:fs'
import { createLogger, type Logger } from '@kernel/log/contract'
import { isRpcError, RpcError } from '@kernel/rpc/contract'
import { createJsonStateFile, quarantineCorruptFile } from '@kernel/state/node'
import {
  DOCUMENT_FILE_VERSION,
  RUNTIME_CLIENT_ID,
  createDocument,
  applyOp,
  createSequencer,
  opChanges,
  panelsInWindow,
  removalSet,
  parseDocument,
  type AppliedOp,
  type DocBatch,
  type DocChange,
  type DocOp,
  type PanelId,
  type SubmitResult,
  type WorkspaceDocument,
} from '../contract'

export interface AppliedEvent {
  seq: number
  op: DocOp
  /** The document the op applied to. */
  before: WorkspaceDocument
  doc: WorkspaceDocument
}

export interface DocumentService {
  get(): WorkspaceDocument
  readonly seq: number
  /** New at every start (the sequencer's epoch). */
  readonly epoch: string
  /** The seq loaded from document.json at start. */
  readonly startSeq: number
  /** The seq of the last document.json write. */
  readonly persistedSeq: number
  /** Runs after each document.json write that moved `persistedSeq`. */
  onPersisted(listener: (seq: number) => void): () => void
  /** A client's op, deduped on its opId. A removal (or a replacePanel, which
   *  drops the old session) the removal guard refuses fails with its code
   *  (`dirty`). */
  submit(op: DocOp): SubmitResult
  /** Who decides whether removing panels loses work (the session host): it
   *  gets the whole removal set and the panels whose work may go, and throws
   *  an `RpcError` to refuse. One guard; the last one set wins. */
  guardRemovals(guard: RemovalGuard | null): void
  /** Adds a rule every op is held to, its clients' and the runtime's own: a
   *  change it names a problem for fails `rejected`, its batch with it. The
   *  slot a module above the document fills (the relations rule). */
  guardChanges(guard: ChangeGuard): () => void
  /** An op the runtime makes itself, with a runtime opId. Returns its seq;
   *  throws `RpcError` (`gone`, `rejected`) when it fails. */
  apply(change: DocChange | DocBatch): number
  /** The ops after `seq` of `epoch`, or null when the client needs the full
   *  document. */
  since(seq: number, epoch: string): AppliedOp[] | null
  /** Runs synchronously after each applied op, in order. */
  subscribe(listener: (event: AppliedEvent) => void): () => void
  /** Writes pending changes now. */
  flush(): Promise<void>
  /** Writes pending changes synchronously and stops. */
  dispose(): void
}

export type RemovalGuard = (removing: ReadonlySet<PanelId>, discard: ReadonlySet<PanelId>) => void

/** Why `change` may not apply to `doc` (the document as the op's earlier
 *  changes left it), or null when it may. */
export type ChangeGuard = (change: DocChange, doc: WorkspaceDocument) => string | null

export interface DocumentServiceOptions {
  /** `dataPaths(dir).document`. */
  file: string
  debounceMs?: number
  /** Applied ops kept for reconnects. */
  keep?: number
  log?: Logger
}

/** document.json. The seq and counters sit next to the document, with when
 *  each client last sent an op: counters of clients gone for a week go. */
interface DocumentFileData {
  version: typeof DOCUMENT_FILE_VERSION
  seq: number
  counters: Record<string, number>
  lastSeen: Record<string, number>
  document: WorkspaceDocument
}

interface Loaded {
  doc: WorkspaceDocument
  seq: number
  counters: [string, number][]
  lastSeen: Map<string, number>
}

const CLIENT_FORGET_MS = 7 * 24 * 60 * 60_000

function load(file: string, log: Logger): Loaded {
  const fresh: Loaded = { doc: createDocument(), seq: 0, counters: [], lastSeen: new Map() }
  let text: string
  try {
    text = fs.readFileSync(file, 'utf8')
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code === 'ENOENT') return fresh
    // Starting empty would write over a layout that is still there.
    throw err
  }
  const parsed = parseDocument(text)
  if (!parsed.ok) {
    const backup = quarantineCorruptFile(file)
    log.error('document.json is invalid (%s); moved to %s, starting empty', parsed.error, backup ?? '(backup failed)')
    return fresh
  }
  const raw = JSON.parse(text) as Partial<DocumentFileData>
  const seq = Number.isSafeInteger(raw.seq) && raw.seq! >= 0 ? raw.seq! : 0
  const now = Date.now()
  const seen = raw.lastSeen && typeof raw.lastSeen === 'object' ? raw.lastSeen : {}
  const lastSeen = new Map<string, number>()
  const counters = Object.entries(raw.counters && typeof raw.counters === 'object' ? raw.counters : {})
    .filter((entry): entry is [string, number] => Number.isSafeInteger(entry[1]) && entry[1] > 0)
    .filter(([clientId]) => {
      const at = typeof seen[clientId] === 'number' ? seen[clientId] : now
      if (clientId !== RUNTIME_CLIENT_ID && now - at > CLIENT_FORGET_MS) return false
      lastSeen.set(clientId, at)
      return true
    })
  return { doc: parsed.doc, seq, counters, lastSeen }
}

export function createDocumentService(options: DocumentServiceOptions): DocumentService {
  const log = options.log ?? createLogger('document')
  const debounceMs = options.debounceMs ?? 250
  const initial = load(options.file, log)
  const sequencer = createSequencer({ doc: initial.doc, seq: initial.seq, counters: initial.counters, keep: options.keep })
  const lastSeen = initial.lastSeen
  const listeners = new Set<(event: AppliedEvent) => void>()
  const persistedListeners = new Set<(seq: number) => void>()
  let persistedSeq = initial.seq
  let removalGuard: RemovalGuard | null = null
  const changeGuards = new Set<ChangeGuard>()
  let runtimeCounter = sequencer.counters.get(RUNTIME_CLIENT_ID) ?? 0

  let disposed = false

  const snapshot = (): DocumentFileData => ({
    version: DOCUMENT_FILE_VERSION,
    seq: sequencer.seq,
    counters: Object.fromEntries(sequencer.counters),
    lastSeen: Object.fromEntries([...sequencer.counters.keys()].map((clientId) => [clientId, lastSeen.get(clientId) ?? Date.now()])),
    document: sequencer.doc,
  })

  // Written through kernel/state (debounced, atomic, one write in flight).
  // The service validated the file above and is its only writer.
  const file = createJsonStateFile<DocumentFileData>({
    file: options.file,
    defaults: snapshot(),
    normalize: (parsed, defaults) => (parsed && typeof parsed === 'object' ? parsed as DocumentFileData : defaults),
    debounceMs,
    onWritten: (written) => {
      if (written.seq <= persistedSeq) return
      persistedSeq = written.seq
      for (const listener of [...persistedListeners]) {
        try { listener(persistedSeq) } catch (err) { log.error('persisted listener failed: %O', err) }
      }
    },
  })

  const schedule = () => {
    if (!disposed) file.set(snapshot())
  }

  const submit = (op: DocOp): SubmitResult => {
    if (disposed) return { status: 'failed', error: { code: 'rejected', message: 'The workspace is closing' } }
    const before = sequencer.doc
    if (op?.opId?.clientId) lastSeen.set(op.opId.clientId, Date.now())
    // A resend of an applied op is the sequencer's duplicate, never refused.
    const resent = !!op?.opId && op.opId.counter <= (sequencer.counters.get(op.opId.clientId) ?? 0)
    if (changeGuards.size > 0 && !resent) {
      let doc = before
      for (const change of opChanges(op)) {
        for (const guard of changeGuards) {
          const problem = guard(change, doc)
          if (problem) return { status: 'failed', error: { code: 'rejected', message: problem } }
        }
        doc = applyOp(doc, change).doc
      }
    }
    const result = sequencer.submit(op)
    if (result.status === 'duplicate') return result
    schedule()
    if (result.status === 'applied') {
      const event: AppliedEvent = { seq: result.seq, op, before, doc: sequencer.doc }
      for (const listener of [...listeners]) {
        try { listener(event) } catch (err) { log.error('document listener failed: %O', err) }
      }
    }
    return result
  }

  return {
    get: () => sequencer.doc,
    get seq() { return sequencer.seq },
    get epoch() { return sequencer.epoch },
    startSeq: initial.seq,
    get persistedSeq() { return persistedSeq },
    onPersisted(listener) {
      persistedListeners.add(listener)
      return () => { persistedListeners.delete(listener) }
    },
    submit(op) {
      if (removalGuard) {
        // Each change is judged on the document the ones before it leave: a
        // panel a batch moves off a canvas does not go with that canvas.
        let doc = sequencer.doc
        for (const change of opChanges(op)) {
          const at = doc
          doc = applyOp(doc, change).doc
          let removing: Set<PanelId>
          let discard: Set<PanelId>
          if (change.kind === 'replacePanel') {
            // The replaced panel's session is dropped: a removal for the guard.
            removing = new Set([change.record.id])
            discard = change.discard ? removing : new Set()
          } else if (change.kind === 'removePanels' || change.kind === 'closeWindow') {
            const ids = change.kind === 'removePanels' ? change.ids : panelsInWindow(at, change.windowId)
            removing = removalSet(at, ids)
            discard = new Set(change.discard ?? [])
          } else {
            continue
          }
          try {
            removalGuard(removing, discard)
          } catch (err) {
            if (!isRpcError(err)) throw err
            const code = err.code === 'dirty' || err.code === 'gone' ? err.code : 'rejected'
            return { status: 'failed', error: { code, message: err.message } }
          }
        }
      }
      return submit(op)
    },
    guardRemovals(guard) { removalGuard = guard },
    guardChanges(guard) {
      changeGuards.add(guard)
      return () => { changeGuards.delete(guard) }
    },
    apply(change) {
      const op = { ...change, opId: { clientId: RUNTIME_CLIENT_ID, counter: ++runtimeCounter } } as DocOp
      const result = submit(op)
      if (result.status === 'failed') throw new RpcError(result.error.code, result.error.message)
      if (result.status === 'duplicate') throw new RpcError('rejected', 'runtime op counter reused')
      return result.seq
    },
    since: (seq, epoch) => sequencer.since(seq, epoch),
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    flush: () => file.flushDurable(),
    dispose() {
      if (disposed) return
      disposed = true
      listeners.clear()
      file.dispose()
      persistedListeners.clear()
    },
  }
}
