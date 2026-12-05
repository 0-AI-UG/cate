// The core's state for the app: every paired workspace, its connection and,
// once the document arrives, its panels. Recomputed and pushed whole on any
// change, coalesced to at most one push per frame (`PUSH_MS`); the app takes
// only the parts that changed.

import { clientIdentity, connectionStatus, connectionUsable, type ConnectionRemedy, type ConnectionState, type RuntimeMismatch } from '@client/connections'
import { documentStoreFor, otherClientsOf, subscribeDocumentStores } from '@client/document'
import { trustStore, type PairedWorkspace } from '@client/workspaces'
import { panelCheckoutHooks } from '@client/host'
import { panelDefinition } from '@panels/definitions'
import { canvasOf, dockPanels, type WorkspaceDocument, type WorktreeMeta } from '@workspace/document/contract'
import { mainWorktree, panelCheckout, parallelWorktrees } from '@workspace/repository/contract'
import type { MobileCanvas, MobileConnection, MobileConnectionAction, MobileCoreState, MobilePanel, MobileWorkspace, MobileWorktree } from '../contract'
import type { MobileClient } from './boot'
import type { MobileAgents } from './agents'
import type { MobileLinks } from './links'
import { relationFieldsOf, relationsOf, type MobileRelations } from './relations'
import type { MobileAvailability } from './availability'

// An app update comes from the App Store: there is nothing to press here.
const MOBILE_ACTIONS: Partial<Record<ConnectionRemedy, MobileConnectionAction>> = {
  updateRuntime: 'updateRuntime',
  retry: 'retry',
  start: 'retry',
  pair: 'pair',
  close: 'forget',
}

export function connectionOf(state: ConnectionState, version: string, startsRuntime = false, updating = false, requiredUpdate: RuntimeMismatch | null = null): MobileConnection {
  const status = connectionStatus(state, { startsRuntime, version, requiredUpdate })
  const text = updating ? 'The workspace will reconnect when the update finishes.' : status?.message ?? (state.kind === 'connected' ? 'Connected' : 'Not connected')
  const actions = [...new Set((updating ? [] : status?.remedies ?? []).map((r) => MOBILE_ACTIONS[r]).filter((a): a is MobileConnectionAction => !!a))]
  return { kind: state.kind, title: updating ? 'Updating workspace' : status?.title ?? '', text, actions, updating, usable: connectionUsable(state, requiredUpdate, updating) }
}

function canvasOfDoc(doc: WorkspaceDocument, canvasId: string | undefined): MobileCanvas | null {
  const canvas = canvasId ? doc.canvases[canvasId] : undefined
  if (!canvas) return null
  return {
    id: canvas.id,
    nodes: Object.values(canvas.nodes).map((node) => ({ id: node.id, rect: { x: node.rect.origin.x, y: node.rect.origin.y, width: node.rect.size.width, height: node.rect.size.height }, panels: dockPanels(node.dock) })),
  }
}

function worktreesOf(worktrees: WorktreeMeta[], root: string): MobileWorktree[] {
  const primary = root ? mainWorktree(worktrees, root) : undefined
  return worktrees.sort((a, b) => Number(b === primary) - Number(a === primary)).map((w) => ({
    id: w.id,
    label: w.label || (w === primary ? 'main' : w.path.split(/[\\/]/).filter(Boolean).pop() ?? w.path),
    color: w.color,
    isPrimary: w === primary,
  }))
}

function panelsOf(doc: WorkspaceDocument, worktrees: readonly WorktreeMeta[], root: string): MobilePanel[] {
  return Object.values(doc.panels).map((panel) => {
    const definition = panelDefinition(panel.type)
    const typeLabel = definition?.label ?? panel.type
    return {
      id: panel.id,
      type: panel.type,
      typeLabel,
      icon: definition?.icon ?? '',
      title: panel.title || typeLabel,
      onCanvas: canvasOf(doc, panel.id),
      canvas: canvasOfDoc(doc, panel.canvasId),
      ...relationFieldsOf(panel),
      detail: definition?.describe?.(panel) ?? null,
      worktreeId: panelCheckout(panel, worktrees, root, panelCheckoutHooks)?.id ?? null,
      switchesWorktree: !!definition?.switchesWorktree,
    }
  })
}

export function snapshotOf(client: MobileClient, agents: MobileAgents, relations: MobileRelations, availability: MobileAvailability, links: MobileLinks): MobileCoreState {
  const workspaces: MobileWorkspace[] = client.workspaces.getSnapshot().entries
    .filter((entry): entry is PairedWorkspace => entry.kind === 'paired')
    .map((entry) => {
      const connection = client.connections.get(entry.id)
      const store = connection ? documentStoreFor(entry.id) : null
      const doc = store?.isSynced() ? store.getSnapshot() : null
      const root = connection?.workspaceRoot ?? ''
      const worktrees = doc ? parallelWorktrees(doc.worktrees) : []
      const relationsEnabled = relations.enabled(entry.id)
      return {
        id: entry.id,
        name: entry.name,
        runtimeId: entry.runtimeId,
        connection: connectionOf(connection?.getState() ?? { kind: 'closed' }, client.version, connection?.startsRuntime, !!connection && client.runtimeUpdates.run(connection) !== null, connection ? client.runtimeUpdates.required(connection) : null),
        panels: doc ? panelsOf(doc, worktrees, root) : null,
        worktrees: worktreesOf(worktrees, root),
        relations: relationsEnabled && doc ? relationsOf(doc) : [],
        relationsEnabled,
        agents: agents.agents(entry.id),
        power: agents.power(entry.id),
        whenClosed: availability.whenClosed(entry.id),
        push: agents.push(entry.id),
        others: connection ? otherClientsOf(entry.id).map((client) => ({ clientId: client.clientId, name: client.device.name, attentive: client.attentive })) : [],
      }
    })
  const listed = new Set(workspaces.map((w) => w.id))
  const closed = client.workspaces.getRecentSnapshot()
    .filter((entry) => entry.kind === 'paired' && !listed.has(entry.id))
    .map((entry) => ({ id: entry.id, name: entry.name }))
  return {
    clientId: clientIdentity().clientId,
    workspaces,
    closed,
    trustPrompt: trustStore.current(),
    linkOpenTarget: client.settings.get('linkOpenTarget'),
    linkPrompt: links.prompt(),
  }
}

/** The least time between two pushes: one per frame. */
export const PUSH_MS = 16

/** Calls `onChange` (coalesced) whenever the snapshot may have changed. */
export function watchState(client: MobileClient, agents: MobileAgents, relations: MobileRelations, availability: MobileAvailability, links: MobileLinks, onChange: () => void): () => void {
  let queued: ReturnType<typeof setTimeout> | null = null
  const schedule = () => {
    if (queued) return
    queued = setTimeout(() => {
      queued = null
      rewire()
      onChange()
    }, PUSH_MS)
  }

  // Listeners on each open connection and document, rewired as they come and go.
  const wired = new Map<object, () => void>()
  const rewire = () => {
    const live = new Set<object>()
    for (const connection of client.connections.getSnapshot()) {
      live.add(connection)
      if (!wired.has(connection)) wired.set(connection, connection.subscribe(schedule))
      const store = documentStoreFor(connection.workspaceId)
      if (store) {
        live.add(store)
        if (!wired.has(store)) wired.set(store, store.subscribe(schedule))
      }
    }
    for (const [target, stop] of wired) {
      if (live.has(target)) continue
      wired.delete(target)
      stop()
    }
  }

  const stops = [
    client.workspaces.subscribe(schedule),
    trustStore.subscribe(schedule),
    client.connections.subscribe(schedule),
    client.runtimeUpdates.subscribe(schedule),
    subscribeDocumentStores(schedule),
    agents.subscribe(schedule),
    relations.subscribe(schedule),
    availability.subscribe(schedule),
    links.subscribe(schedule),
    client.settings.subscribe(schedule),
  ]
  rewire()
  return () => {
    if (queued) clearTimeout(queued)
    for (const stop of stops) stop()
    for (const stop of wired.values()) stop()
    wired.clear()
  }
}

