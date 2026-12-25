// Opening a workspace, the one flow every client runs and shows:
// select it, connect, receive its first document, settle its trust. While
// that is on the way the workspace is `opening`; a client shows its windows
// only once it is `ready`, so nothing drawn on the way (an empty document,
// a layout the trust answer takes away) is replaced a moment later.
//
// `openTrusted` opens: the connection first, then the trust question once
// its runtime answers. The workspace counts as opening from the call until
// that answer. `workspacePhase` is the rule, `workspacePhaseOf` and
// `subscribeWorkspacePhase` apply it to an open workspace.

import type { Connections, ConnectionState, WorkspaceConnection } from '@client/connections'
import { documentStoreFor, subscribeDocumentStores } from '@client/document'
import { trustStore, type TrustStore } from './trust'
import { workspaceLocation, type MachineList } from './machineList'

/** How far a workspace is: `ready` once its first document arrived and its
 *  trust is settled (its windows show, covered while the connection is
 *  down); `opening` while its runtime, that document or the trust answer is
 *  on the way; `unavailable` when the connection failed before; `closed`
 *  without a connection in this client (declined, disconnected). */
export type WorkspacePhase = 'opening' | 'ready' | 'unavailable' | 'closed'

export function workspacePhase(input: { state: ConnectionState | null; synced: boolean; trusting: boolean }): WorkspacePhase {
  const { state, synced, trusting } = input
  if (!state || state.kind === 'closed') return 'closed'
  if (synced && !trusting) return 'ready'
  return state.kind === 'connecting' || state.kind === 'connected' ? 'opening' : 'unavailable'
}

/** Workspaces between `openTrusted` and their trust answer. */
const trusting = new Map<string, number>()
const listeners = new Set<() => void>()

function notify(): void {
  for (const listener of [...listeners]) {
    try { listener() } catch { /* isolate listeners */ }
  }
}

function holdTrusting(workspaceId: string): () => void {
  trusting.set(workspaceId, (trusting.get(workspaceId) ?? 0) + 1)
  notify()
  let held = true
  return () => {
    if (!held) return
    held = false
    const left = (trusting.get(workspaceId) ?? 1) - 1
    if (left > 0) trusting.set(workspaceId, left)
    else trusting.delete(workspaceId)
    notify()
  }
}

/** The phase of a workspace in this client now. */
export function workspacePhaseOf(connections: Pick<Connections, 'get'>, workspaceId: string): WorkspacePhase {
  return workspacePhase({
    state: connections.get(workspaceId)?.state ?? null,
    synced: documentStoreFor(workspaceId)?.isSynced() ?? false,
    trusting: trusting.has(workspaceId),
  })
}

/** Calls `listener` whenever what `workspacePhaseOf` reads may have changed. */
export function subscribeWorkspacePhase(
  connections: Pick<Connections, 'get' | 'subscribe'>,
  workspaceId: string,
  listener: () => void,
): () => void {
  let inner: (() => void)[] = []
  const follow = () => {
    for (const stop of inner) stop()
    const connection = connections.get(workspaceId)
    const document = documentStoreFor(workspaceId)
    inner = [connection?.subscribe(listener), document?.subscribe(listener)].filter((stop) => stop !== undefined)
  }
  const onSources = () => { follow(); listener() }
  listeners.add(listener)
  const stops = [connections.subscribe(onSources), subscribeDocumentStores(onSources), () => { listeners.delete(listener) }]
  follow()
  return () => {
    for (const stop of [...stops, ...inner]) stop()
    inner = []
  }
}

/** Resolves true once the connection is connected, false when it closes.
 *  Trust is asked only of a runtime that answers: an incompatible one
 *  answers nothing but its update, so the mismatch is resolved first. */
function whenConnected(connection: WorkspaceConnection): Promise<boolean> {
  return new Promise((resolve) => {
    const check = () => {
      const { kind } = connection.state
      if (kind !== 'connected' && kind !== 'closed') return
      off()
      resolve(kind === 'connected')
    }
    const off = connection.subscribe(check)
    check()
  })
}

export interface OpeningDeps {
  machines: Pick<MachineList, 'get' | 'machine' | 'getSnapshot' | 'subscribe' | 'open'>
  connections: Pick<Connections, 'get' | 'close'>
  store?: TrustStore
}

/** After a workspace was opened: waits for its runtime and makes sure the
 *  workspace is trusted, asking the person unless `ask` is off. `declined`:
 *  it is not; `closed`: the connection closed first. */
async function ensureOpenedTrusted(deps: OpeningDeps, workspaceId: string, ask: boolean): Promise<'trusted' | 'declined' | 'closed'> {
  const connection = deps.connections.get(workspaceId)
  const entry = deps.machines.get(workspaceId)
  if (!connection || !entry || !(await whenConnected(connection))) return 'closed'
  const trusted = ask
    ? await (deps.store ?? trustStore).ensureTrusted(workspaceId, workspaceLocation(entry, deps.machines.machine(entry.machine)))
    : await connection.runtime.workspace.getTrust().then((trust) => trust.trusted, () => false)
  return trusted ? 'trusted' : 'declined'
}

type OpenResult = { trusted: Promise<boolean> }
interface PendingOpen { asks: boolean; result: Promise<OpenResult> }
const pendingOpens = new WeakMap<object, Map<string, PendingOpen>>()

/** Opens a workspace (when it is not open) the way every client does: the
 *  connection first, then the trust question once its runtime answers; a
 *  declined workspace is left again but stays in the list. The workspace is
 *  `opening` until the answer. Rejects when opening fails;
 *  `trusted` settles once the question is answered. With `ask` off an
 *  untrusted workspace is left without a question. */
export async function openTrusted(deps: OpeningDeps, workspaceId: string, { ask = true } = {}): Promise<OpenResult> {
  let pending = pendingOpens.get(deps.connections)
  if (!pending) { pending = new Map(); pendingOpens.set(deps.connections, pending) }
  const existing = pending.get(workspaceId)
  if (existing && (existing.asks || !ask)) return existing.result
  if (existing) {
    // The person opens what was being joined quietly: ask when it was left.
    await existing.result.then(({ trusted }) => trusted, () => false)
    return openTrusted(deps, workspaceId)
  }
  if (deps.connections.get(workspaceId)) return { trusted: Promise.resolve(true) }
  const release = holdTrusting(workspaceId)
  const finish = () => { pending!.delete(workspaceId); release() }
  const result = Promise.resolve().then(async () => {
    await deps.machines.open(workspaceId)
    const trusted = ensureOpenedTrusted(deps, workspaceId, ask).then((answer) => {
      if (answer === 'declined') deps.connections.close(workspaceId)
      return answer === 'trusted'
    }).finally(finish)
    return { trusted }
  }).catch((err) => { finish(); throw err })
  pending.set(workspaceId, { asks: ask, result })
  return result
}

/** Once `machine` has sent its list, joins the shown workspaces already open
 *  on it, so a client started again shows what their agents do. One that is
 *  not trusted is left alone. Returns the stop. */
export function joinRunning(deps: OpeningDeps, machine: string): () => void {
  let off = () => {}
  const check = () => {
    if (!deps.machines.machine(machine)?.live) return
    off()
    for (const entry of deps.machines.getSnapshot().entries) {
      if (entry.machine === machine && entry.open) openTrusted(deps, entry.id, { ask: false }).catch(() => {})
    }
  }
  off = deps.machines.subscribe(check)
  check()
  return () => off()
}
