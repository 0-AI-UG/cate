// The document store, client state and window layouts of each open
// workspace, looked up by workspaceId. `attachDocuments` keeps them in step
// with the open connections.

import type { WorkspaceViewsStore } from './workspaceViews'
import type { WorkspaceConnection, WorkspaceConnections } from '@client/connections'
import { createClientStateStore, type ClientStateStore } from './clientState'
import type { PresenceClient, WindowId } from '@workspace/document/contract'
import { reportPresence, watchOtherClients } from './presence'
import { createDocumentStore, type DocumentStore } from './store'
import { createWindowLayoutStore, type WindowLayoutStore } from './windowLayout'

interface Open {
  connection: WorkspaceConnection
  document: DocumentStore
  state: ClientStateStore
  layouts: WindowLayoutStore
  /** The other clients in the workspace now. */
  others: readonly PresenceClient[]
  stop: () => void
}

const open = new Map<string, Open>()
const listeners = new Set<() => void>()
let version = 0

const changed = () => {
  version++
  for (const listener of [...listeners]) {
    try { listener() } catch { /* isolate listeners */ }
  }
}

export function documentStoreFor(workspaceId: string): DocumentStore | null {
  return open.get(workspaceId)?.document ?? null
}

export function clientStateFor(workspaceId: string): ClientStateStore | null {
  return open.get(workspaceId)?.state ?? null
}

export function windowLayoutsFor(workspaceId: string): WindowLayoutStore | null {
  return open.get(workspaceId)?.layouts ?? null
}

/** The other clients in an open workspace (presence, section 7.6); changes
 *  reach `subscribeDocumentStores` listeners. */
export function otherClientsOf(workspaceId: string): readonly PresenceClient[] {
  return open.get(workspaceId)?.others ?? NO_CLIENTS
}

const NO_CLIENTS: readonly PresenceClient[] = []

/** The workspaces with a document store, in attach order. */
export function documentWorkspaceIds(): string[] {
  return [...open.keys()]
}

export function subscribeDocumentStores(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

export function documentStoresVersion(): number {
  return version
}

/** Builds the document mirror, client state and presence reporting of a
 *  connection. `windowId` is the document window this client draws, if it
 *  draws one as a dock: its layout is there with the first document, before
 *  anything is on screen. Returns a function that tears them down. */
export function attachDocument(connection: WorkspaceConnection, views?: WorkspaceViewsStore, windowId?: WindowId): () => void {
  const onReady = (listener: (info: { reconnect: boolean }) => void) => connection.rpc.onReady(listener)
  const document = createDocumentStore({
    clientId: connection.clientId,
    nextCounter: connection.identity.nextCounter,
    remote: connection.runtime.document,
    onReady,
  })
  const state = createClientStateStore(views?.viewports(connection.workspaceId))
  const stopRemember = views?.remember(connection.workspaceId, state)
  const layouts = createWindowLayoutStore({ document, saved: views?.layouts(connection.workspaceId) })
  const stopRememberLayouts = views?.rememberLayouts(connection.workspaceId, layouts, document)
  if (windowId) layouts.arrange(windowId)
  let previousPanels = document.getSnapshot().panels
  const stopViewCleanup = document.subscribe(() => {
    const panels = document.getSnapshot().panels
    if (panels === previousPanels) return
    previousPanels = panels
    state.retainPanelViews(new Set(Object.keys(panels)))
  })
  const stopPresence = reportPresence(state, { report: (p) => connection.runtime.presence.report(p), onReady })
  const entry: Open = {
    connection,
    document,
    state,
    layouts,
    others: NO_CLIENTS,
    stop: () => {
      stopRemember?.()
      stopRememberLayouts?.()
      layouts.dispose()
      stopViewCleanup()
      stopPresence()
      stopOthers()
      document.dispose()
    },
  }
  const stopOthers = watchOtherClients(connection.runtime.presence, connection.clientId, (others) => {
    entry.others = others
    if (open.get(connection.workspaceId) === entry) changed()
  })
  open.get(connection.workspaceId)?.stop()
  open.set(connection.workspaceId, entry)
  changed()
  return () => {
    if (open.get(connection.workspaceId) !== entry) return
    open.delete(connection.workspaceId)
    entry.stop()
    changed()
  }
}

/** Keeps one document mirror per open connection. */
export function attachDocuments(connections: WorkspaceConnections, views?: WorkspaceViewsStore, windowId?: WindowId): () => void {
  const attached = new Map<WorkspaceConnection, () => void>()
  const sync = () => {
    const current = new Set(connections.getSnapshot())
    for (const [connection, detach] of attached) {
      if (current.has(connection)) continue
      attached.delete(connection)
      detach()
    }
    for (const connection of current) {
      if (!attached.has(connection)) attached.set(connection, attachDocument(connection, views, windowId))
    }
  }
  const stop = connections.subscribe(sync)
  sync()
  return () => {
    stop()
    for (const detach of attached.values()) detach()
    attached.clear()
  }
}
