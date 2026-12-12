// Where views get their session channels: the open workspace connections,
// attached once by the client core (`attachSessions`); tests attach a fake.

import type { SessionHandle } from '@client/connections'

/** The part of `WorkspaceConnections` the host uses. */
export interface ConnectionLookup {
  get(workspaceId: string): { subscribeSession(panelId: string): SessionHandle } | undefined
  subscribe(listener: () => void): () => void
}

let connections: ConnectionLookup | null = null
const listeners = new Set<() => void>()
let unsubscribe: (() => void) | null = null

const changed = () => {
  for (const listener of [...listeners]) {
    try { listener() } catch { /* isolate listeners */ }
  }
}

/** Views acquire their sessions from `next` until the returned stop. */
export function attachSessions(next: ConnectionLookup): () => void {
  unsubscribe?.()
  connections = next
  unsubscribe = next.subscribe(changed)
  changed()
  return () => {
    if (connections !== next) return
    unsubscribe?.()
    unsubscribe = null
    connections = null
    changed()
  }
}

/** A new reference on the panel's session channel, or null while the
 *  workspace has no connection. */
export function acquireSession<S = unknown>(workspaceId: string, panelId: string): SessionHandle<S> | null {
  return (connections?.get(workspaceId)?.subscribeSession(panelId) as SessionHandle<S> | undefined) ?? null
}

/** The handle's snapshot when it is one of a `type` session, else null. A
 *  panel replaced under its id (a surface becoming a browser) changes type in
 *  the document before the runtime restarts its channel, which until then
 *  still holds the old session's snapshot. */
export function sessionSnapshot<S>(handle: SessionHandle<S> | null, type: string): S | null {
  const state = handle?.getSnapshot()
  return state && state.subject === type ? state.snapshot : null
}

/** Called when connections open or close. */
export function subscribeSessions(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

/** What issues the workspace's handles (its connection), or null. A view
 *  keeps its handle while this stays the same, so another workspace's
 *  connection opening or closing never detaches it. */
export function sessionOwner(workspaceId: string): unknown {
  return connections?.get(workspaceId) ?? null
}

/** Holds the panel's session while its workspace has a connection, taking a
 *  new handle when that connection changes (`sessionOwner`). `onChange` gets
 *  the current handle (null while there is no connection) on every swap and
 *  every snapshot. Views outside React follow their session here. Returns
 *  the stop, which releases the handle. */
export function followSession<S = unknown>(
  workspaceId: string,
  panelId: string,
  onChange: (session: SessionHandle<S> | null) => void,
): () => void {
  let owner: unknown = null
  let session: SessionHandle<S> | null = null
  let offSession: (() => void) | null = null
  let stopped = false
  const release = () => {
    offSession?.()
    session?.release()
    offSession = null
    session = null
  }
  const follow = () => {
    const next = sessionOwner(workspaceId)
    if (next === owner) return
    release()
    owner = next
    const handle = acquireSession<S>(workspaceId, panelId)
    session = handle
    if (handle) offSession = handle.subscribe(() => onChange(handle))
    onChange(handle)
  }
  const offConnections = subscribeSessions(follow)
  follow()
  return () => {
    if (stopped) return
    stopped = true
    offConnections()
    release()
  }
}
