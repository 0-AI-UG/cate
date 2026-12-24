// Closing panels, from any UI: a tab's close button, Cmd+W, a window's close, a
// selection or an area on a canvas. Four steps, in this order:
//
//   1. what a canvas among them holds may move elsewhere (`holds`)
//   2. every session that could lose work is asked whether it would (`work`)
//   3. the person is asked once, whatever and however much there is
//   4. one op goes to the runtime: the moves, `removePanels` and whatever goes
//      along (an area and its items), so a close is one undo step
//
// Nothing changes before the person has answered everything, except the files
// they chose to save. The runtime checks the removal again and refuses one that
// would lose work nobody was asked about; the person is told.

import { applyOp, removalSet, type DocBatch, type DocChange, type PanelId, type PanelRecord, type WorkspaceDocument } from '@workspace/document/contract'
import { clientUi, errorMessage } from '@kernel/interaction'
import { isRpcError, type RpcError } from '@kernel/rpc/contract'
import type { PrepareCloseOp } from '@panels/framework/contract'
import type { SessionHandle } from '@client/connections'
import { documentStoreFor, type DocumentStore } from '@client/document'
import { acquireSession } from './sessions'

export type CloseAnswer = 'save' | 'discard' | 'cancel'

declare module '@kernel/interaction/contract' {
  interface ClientUi {
    /** A close that would lose the work of several panels, or of a container's.
     *  `save` only when `canSave`; it drops what cannot be saved. */
    confirmCloseWork?(request: { message: string; detail: string; canSave: boolean }): Promise<CloseAnswer>
  }
}

export interface CloseContext {
  workspaceId: string
  record: PanelRecord
  session: SessionHandle
}

/** The work panels of a type can lose. Their session decides whether closing
 *  would (`closeBlocker`); this is how the client asks about it. */
export interface PanelWork<S = unknown> {
  /** Names it for a count: "running program", "running programs". */
  noun: { one: string; many: string }
  /** The question when this panel is all that closes. `blocker` is the
   *  session's `dirty` error, with its words and data. */
  ask(context: CloseContext, blocker: RpcError): Promise<CloseAnswer>
  /** Saves it; false when the person cancelled (a draft needs a place).
   *  Without one the work can only be dropped. */
  save?(context: CloseContext): Promise<boolean>
  /** A compatible runtime of an earlier release may not know `prepareClose`:
   *  what it would refuse, read off the session's snapshot. */
  blockerIn?(snapshot: S): RpcError | null
}

/** Panels a close leaves open after all, and the changes that move them. */
export interface KeptPanels {
  panels: PanelId[]
  changes: DocChange[]
}

export interface PanelClose<S = unknown> {
  work?: PanelWork<S>
  /** For a type that holds panels: whether they stay open elsewhere. Asks, and
   *  changes nothing. Null when there is nothing to choose. `doc` has the moves
   *  of the containers asked before. */
  holds?(request: { doc: WorkspaceDocument; record: PanelRecord; closing: ReadonlySet<PanelId> }): Promise<KeptPanels | 'close' | 'cancel' | null>
}

const types = new Map<string, PanelClose>()

/** How panels of `type` close; a type that can lose nothing registers nothing. */
export function registerPanelClose<S>(type: string, close: PanelClose<S>): () => void {
  types.set(type, close as PanelClose)
  return () => { if (types.get(type) === close) types.delete(type) }
}

/** The session's snapshot once it has one, or null after two seconds. */
function firstSnapshot(session: SessionHandle): Promise<unknown> {
  const current = () => session.getSnapshot()?.snapshot ?? null
  if (current() !== null) return Promise.resolve(current())
  return new Promise((resolve) => {
    const finish = () => { clearTimeout(timer); off(); resolve(current()) }
    const timer = setTimeout(finish, 2000)
    const off = session.subscribe(() => { if (current() !== null) finish() })
  })
}

/** What closing the panels `closing` together would lose of this one's work. */
async function blockerOf(session: SessionHandle, work: PanelWork, closing: ReadonlySet<PanelId>): Promise<RpcError | null> {
  try {
    await session.send({ kind: 'prepareClose', closing: [...closing] } satisfies PrepareCloseOp)
    return null
  } catch (err) {
    if (isRpcError(err, 'dirty')) return err
    if (isRpcError(err, 'gone')) return null
    if (!isRpcError(err, 'rejected')) throw err
    const snapshot = work.blockerIn ? await firstSnapshot(session) : null
    return snapshot === null ? null : work.blockerIn!(snapshot)
  }
}

interface Loss {
  context: CloseContext
  work: PanelWork
  blocker: RpcError
}

/** Asks the sessions of `closing`, all at once, what would be lost, and hands
 *  it to `then` while they are held. */
async function withLosses<T>(workspaceId: string, doc: WorkspaceDocument, closing: ReadonlySet<PanelId>, then: (losses: Loss[]) => Promise<T>): Promise<T> {
  const asked = [...closing].flatMap((id) => {
    const record = doc.panels[id]
    const work = record && types.get(record.type)?.work
    const session = work ? acquireSession(workspaceId, id) : null
    return work && session ? [{ work, context: { workspaceId, record, session } }] : []
  })
  try {
    const blockers = await Promise.all(asked.map(({ work, context }) => blockerOf(context.session, work, closing)))
    return await then(asked.flatMap((entry, i) => (blockers[i] ? [{ ...entry, blocker: blockers[i] }] : [])))
  } finally {
    for (const { context } of asked) context.session.release()
  }
}

/** "3 running programs and 1 editor with unsaved edits" */
function describeLosses(losses: readonly Loss[]): string {
  const counts = new Map<PanelWork, number>()
  for (const { work } of losses) counts.set(work, (counts.get(work) ?? 0) + 1)
  return [...counts].map(([{ noun }, count]) => `${count} ${count === 1 ? noun.one : noun.many}`).join(' and ')
}

/** What closing `ids` would take, for a question that is about more than the
 *  panels (deleting a worktree). `lost` names the work, `discard` is whose. */
export async function closeLosses(workspaceId: string, ids: readonly PanelId[]): Promise<{ count: number; lost: string | null; discard: PanelId[] }> {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const closing = doc ? removalSet(doc, ids.filter((id) => doc.panels[id])) : new Set<PanelId>()
  if (!doc || closing.size === 0) return { count: 0, lost: null, discard: [] }
  return withLosses(workspaceId, doc, closing, async (losses) => ({
    count: closing.size,
    lost: losses.length ? describeLosses(losses) : null,
    discard: losses.map(({ context }) => context.record.id),
  }))
}

export interface CloseRequest {
  ids: readonly PanelId[]
  /** The container that closes with them, as the question names it. */
  what?: string
  /** The person already chose to close them all: only lost work asks. */
  agreed?: boolean
}

/** A close the person agreed to: what to remove, after `moves`. */
export interface AgreedClose {
  ids: PanelId[]
  moves: DocChange[]
  /** The panels whose work it drops. */
  discard: PanelId[]
}

/** Steps 1 to 3. Null when the person kept the panels, or when what they would
 *  lose could not be read or saved (which is shown). */
export async function askClose(workspaceId: string, { ids, what, agreed }: CloseRequest): Promise<AgreedClose | null> {
  let doc = documentStoreFor(workspaceId)?.getSnapshot()
  if (!doc) return null
  let known = ids.filter((id) => doc!.panels[id])
  let sure = agreed
  const moves: DocChange[] = []
  const moved: PanelId[] = []
  for (const id of known) {
    const record: PanelRecord = doc.panels[id]
    const answer: KeptPanels | 'close' | 'cancel' | null | undefined = await types.get(record.type)?.holds?.({ doc, record, closing: removalSet(doc, known) })
    if (!answer) continue
    if (answer === 'cancel') return null
    if (known.length === 1 && !what) sure = true
    if (answer === 'close') continue
    for (const change of answer.changes) doc = applyOp(doc, change).doc
    moves.push(...answer.changes)
    moved.push(...answer.panels)
  }
  known = known.filter((id) => !moved.includes(id))
  const closing = removalSet(doc, known)
  const canvas = known.length === 1 && doc.panels[known[0]].canvasId !== undefined
  const container = what ?? (canvas ? 'this canvas' : null)
  const count = closing.size - (canvas && !what ? 1 : 0)
  const panels = `${count} ${count === 1 ? 'panel' : 'panels'}`
  const message = container ? `Close ${container}${count > 0 ? ` and its ${panels}` : ''}?` : `Close ${panels}?`
  try {
    return await withLosses(workspaceId, doc, closing, async (losses) => {
      const answer = await askOnce(losses, message, sure || (!container && count < 2))
      if (answer === 'cancel') return null
      const discard: PanelId[] = []
      for (const { context, work } of losses) {
        if (answer === 'discard' || !work.save) discard.push(context.record.id)
        else if (!(await work.save(context))) return null
      }
      // A runtime of an earlier release reads a batch as it finds the document,
      // with the moved panels still in the close.
      return { ids: known, moves, discard: [...discard, ...moved] }
    })
  } catch (err) {
    clientUi().showError(`Nothing was closed. ${errorMessage(err)}`)
    return null
  }
}

async function askOnce(losses: readonly Loss[], message: string, sure: boolean | undefined): Promise<CloseAnswer> {
  const ui = clientUi()
  if (losses.length === 0) return sure || await ui.confirm(message) ? 'discard' : 'cancel'
  if (losses.length === 1 && sure) return losses[0].work.ask(losses[0].context, losses[0].blocker)
  const detail = `Open work: ${describeLosses(losses)}.`
  if (ui.confirmCloseWork) return ui.confirmCloseWork({ message, detail, canSave: losses.some(({ work }) => !!work.save) })
  return await ui.confirm(`${message}\n\n${detail}`) ? 'discard' : 'cancel'
}

/** Step 4. False when it did not apply here; a refusal by the runtime, which
 *  brings the panels back, is told to the person when it comes. */
export function sendClose(store: DocumentStore, changes: readonly DocChange[]): boolean {
  const change: DocChange | DocBatch = changes.length === 1 ? changes[0] : { kind: 'batch', changes: [...changes] }
  const result = store.propose(change)
  if (!result.ok) return false
  const { clientId, counter } = result.opId
  const isIt = ({ opId }: { opId: { clientId: string; counter: number } }) => opId.clientId === clientId && opId.counter === counter
  const stop = () => { offRefused(); offChange() }
  const offRefused = store.onRefused(({ op, message }) => {
    if (!isIt(op)) return
    stop()
    clientUi().showError(`Nothing was closed. ${message}.`)
  })
  // It is settled once it is no longer pending; a refusal is reported right
  // after that change.
  const offChange = store.subscribe(() => { if (!store.pending.some(isIt)) queueMicrotask(stop) })
  if (!store.pending.some(isIt)) stop()
  return true
}

/** Closes panels once the person agreed. `along` are the changes that go with
 *  them, read from the document as it is by then. True once the op went. */
export async function closeWith(workspaceId: string, request: CloseRequest, along: (doc: WorkspaceDocument) => DocChange[] = () => []): Promise<boolean> {
  const agreed = await askClose(workspaceId, request)
  const store = documentStoreFor(workspaceId)
  if (!agreed || !store) return false
  const now = store.getSnapshot()
  const ids = agreed.ids.filter((id) => now.panels[id])
  const { moves, discard } = agreed
  const changes: DocChange[] = [
    ...moves,
    ...(ids.length ? [{ kind: 'removePanels' as const, ids, ...(discard.length ? { discard } : {}) }] : []),
    ...along(now),
  ]
  return changes.length > 0 && sendClose(store, changes)
}

/** Closes panels, asking as `askClose` does. */
export async function closePanels(workspaceId: string, ids: readonly PanelId[]): Promise<boolean> {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  return !!doc && ids.some((id) => doc.panels[id]) && closeWith(workspaceId, { ids })
}

export function closePanel(workspaceId: string, panelId: PanelId): Promise<boolean> {
  return closePanels(workspaceId, [panelId])
}
