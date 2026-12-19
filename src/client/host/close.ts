// Closing panels from generic UI (a tab's close button, Cmd+W, a window's
// close). The view side asks the user before anything destructive (11.2 rule
// 6): closing several panels at once asks once first (`confirmBulkClose`,
// every bulk close: Close All, Close Others, a multi-selection, a window),
// then each panel type's view module's close guard runs with a session
// handle whether or not the view is mounted. Then one op goes to the runtime:
// `removePanels`, with whatever goes along with the panels (an area and the
// items in it) in the same batch, so it is one undo step.

import { removalSet, type DocChange, type PanelId, type PanelRecord, type WorkspaceDocument } from '@workspace/document/contract'
import { clientUi } from '@kernel/interaction'
import { isRpcError, type RpcError } from '@kernel/rpc/contract'
import type { PrepareCloseOp } from '@panels/framework/contract'
import type { SessionHandle } from '@client/connections'
import { documentStoreFor } from '@client/document'
import { acquireSession } from './sessions'

export interface CloseGuardContext {
  workspaceId: string
  record: PanelRecord
  /** The panel's session channel, held for the guard's duration. */
  session: SessionHandle | null
  /** Every panel this close removes (a canvas takes the panels on it). */
  closing: ReadonlySet<PanelId>
}

/** Resolves false to keep the panel, true to close it, `discard` to close it
 *  dropping its unsaved work (the answer travels in the removal op, 11.2
 *  rule 6). It may send session ops first (save) with the user's answer. */
export type CloseGuard = (context: CloseGuardContext) => Promise<boolean | 'discard'> | boolean | 'discard'

/** Answers a close the panel's session refused: `blocker` is its `dirty`
 *  error, with the session's words and data. Resolves like a `CloseGuard`. */
export type DirtyCloseAnswer = (context: CloseGuardContext & { session: SessionHandle }, blocker: RpcError) => Promise<boolean | 'discard'> | boolean | 'discard'

/** The close guard of a type whose session decides what closing would lose:
 *  it asks the session (`prepareClose`) and asks the person only when the
 *  session answers `dirty`. Without a session the runtime still refuses a
 *  removal that would lose work. A compatible runtime of an earlier release
 *  may not know the op: then `blockerIn` reads the session's snapshot for
 *  what that runtime would refuse. */
export function sessionCloseGuard<S = unknown>(onDirty: DirtyCloseAnswer, blockerIn?: (snapshot: S) => RpcError | null): CloseGuard {
  return async (context) => {
    const { session } = context
    if (!session) return true
    try {
      await session.send({ kind: 'prepareClose', closing: [...context.closing] } satisfies PrepareCloseOp)
      return true
    } catch (err) {
      if (isRpcError(err, 'rejected')) {
        const snapshot = blockerIn ? await firstSnapshot(session) : null
        const blocker = snapshot === null ? null : blockerIn!(snapshot as S)
        return blocker ? onDirty({ ...context, session }, blocker) : true
      }
      if (!isRpcError(err, 'dirty')) throw err
      return onDirty({ ...context, session }, err)
    }
  }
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

/** A close the guards agreed to, and the panels whose work it drops. */
export interface ConfirmedClose {
  discard: PanelId[]
}

const guards = new Map<string, CloseGuard>()

export function registerPanelCloseGuard(type: string, guard: CloseGuard): () => void {
  guards.set(type, guard)
  return () => { if (guards.get(type) === guard) guards.delete(type) }
}

/** The bulk-close rule: closing more than one panel at once, or a container
 *  (`what`, "this window") with its panels, asks once before the guards.
 *  True to go ahead. */
export async function confirmBulkClose(count: number, what?: string): Promise<boolean> {
  if (what ? count < 1 : count < 2) return true
  const panels = `${count} ${count === 1 ? 'panel' : 'panels'}`
  return clientUi().confirm(what ? `Close ${what} and its ${panels}?` : `Close ${panels}?`)
}

/** Asks every guard for the panels a close would remove, in document order.
 *  Resolves null when any declines. */
export async function confirmClose(workspaceId: string, ids: readonly PanelId[]): Promise<ConfirmedClose | null> {
  const store = documentStoreFor(workspaceId)
  const doc = store?.getSnapshot()
  if (!store || !doc) return null
  const discard: PanelId[] = []
  const known = ids.filter((id) => doc.panels[id])
  let closing = removalSet(doc, known)
  for (const id of [...closing]) {
    // A guard may move panels out of the close (a canvas moving its panels
    // to another canvas): those are no longer asked about.
    if (!closing.has(id)) continue
    const record = doc.panels[id]
    const guard = record ? guards.get(record.type) : undefined
    if (!record || !guard) continue
    const session = acquireSession(workspaceId, id)
    try {
      const answer = await guard({ workspaceId, record, session, closing })
      if (!answer) return null
      if (answer === 'discard') discard.push(id)
    } finally {
      session?.release()
    }
    const now = store.getSnapshot()
    closing = removalSet(now, known.filter((known) => now.panels[known]))
  }
  return { discard: discard.filter((id) => closing.has(id)) }
}

/** Closes panels after the bulk question and their guards agree. Resolves
 *  true once the op went. */
export async function closePanels(workspaceId: string, ids: readonly PanelId[]): Promise<boolean> {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const known = doc ? ids.filter((id) => doc.panels[id]) : []
  if (known.length === 0) return false
  if (!(await confirmBulkClose(known.length))) return false
  return closeAsked(workspaceId, known)
}

/** The rest of every close once the person agreed to it as a whole: the
 *  guards, then the one op. `along` are the changes that go with the panels,
 *  read from the document as it is by then. */
export async function closeAsked(workspaceId: string, ids: readonly PanelId[], along: (doc: WorkspaceDocument) => DocChange[] = () => []): Promise<boolean> {
  const confirmed = await confirmClose(workspaceId, ids)
  const store = documentStoreFor(workspaceId)
  if (!confirmed || !store) return false
  const now = store.getSnapshot()
  const remaining = ids.filter((id) => now.panels[id])
  const { discard } = confirmed
  const changes: DocChange[] = [
    ...(remaining.length ? [{ kind: 'removePanels' as const, ids: remaining, ...(discard.length ? { discard } : {}) }] : []),
    ...along(now),
  ]
  if (changes.length === 0) return false
  return store.propose(changes.length === 1 ? changes[0] : { kind: 'batch', changes }).ok
}

export function closePanel(workspaceId: string, panelId: PanelId): Promise<boolean> {
  return closePanels(workspaceId, [panelId])
}
