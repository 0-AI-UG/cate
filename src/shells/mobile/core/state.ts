// The core's state for the app: the computers, all their workspaces and, once
// a workspace's document arrives, its panels; the home's threads and search; the
// active theme. Recomputed and pushed whole on any
// change, coalesced to at most one push per frame (`PUSH_MS`); the app takes
// only the parts that changed.

import { clientIdentity, connectionStatus, connectionUsable, runtimeMismatch, type MachineConnection, type ConnectionRemedy, type ConnectionState, type RuntimeMismatch, type WorkspaceConnection } from '@client/connections'
import { documentStoreFor, otherClientsOf, subscribeDocumentStores } from '@client/document'
import { trustStore } from '@client/machines'
import { panelCheckoutHooks, panelDefinition } from '@client/host'
import { canvasOf, dockPanels, type WorkspaceDocument, type WorktreeMeta } from '@workspace/document/contract'
import { panelCheckout, panelWorktreeTint, parallelWorktrees, primaryFirst, worktreeColor, worktreeLabel } from '@workspace/repository/contract'
import type { Theme } from '@kernel/interaction/contract'
import type { MobileCanvas, MobileConnection, MobileConnectionAction, MobileCoreState, MobilePanel, MobileWorkspace, MobileWorktree } from '../contract'
import type { MobileClient } from './boot'
import type { MobileAgents } from './agents'
import type { MobileLinks } from './links'
import { CONTEXT_MODES, relationFieldsOf, relationsOf, type MobileRelations } from './relations'
import type { MobileComputers } from './computers'
import type { MobileThreads } from './threads'
import { colorHex, mobileThemeOf, type MobileAppearance } from './theme'
import { canvasItemsOf } from './canvasItems'

// An app update comes from the App Store: there is nothing to press here.
const MOBILE_ACTIONS: Partial<Record<ConnectionRemedy, MobileConnectionAction>> = {
  updateRuntime: 'updateRuntime',
  retry: 'retry',
  start: 'retry',
  pair: 'pair',
  close: 'forget',
}

interface Update {
  running: boolean
  required: RuntimeMismatch | null
}
const NO_UPDATE: Update = { running: false, required: null }

const updateOf = ({ runtimeUpdates }: MobileClient, machine: MachineConnection | undefined): Update =>
  machine ? { running: runtimeUpdates.run(machine) !== null, required: runtimeUpdates.required(machine) } : NO_UPDATE

/** The states that are about the computer as a whole, in its words. */
function computerWords(state: ConnectionState, version: string, required: RuntimeMismatch | null, opening: boolean): { title: string; text: string } | null {
  const mismatch = required ?? runtimeMismatch(state, version)
  if (mismatch?.update === 'app') {
    return { title: 'Update Cate', text: `The computer runs Cate ${mismatch.runtimeVersion}, newer than this app (${version}). Update this app to use it.` }
  }
  if (mismatch) {
    return { title: 'Computer needs an update', text: `The computer runs Cate ${mismatch.runtimeVersion}. Update it to ${version} to use it. That ends the terminals and running agents of all its workspaces.` }
  }
  if (state.kind === 'connecting') return { title: 'Connecting', text: opening ? 'Opening the workspace.' : 'Connecting to the computer.' }
  if (state.kind === 'stopped' && !opening) return { title: 'Cate is not running', text: 'Start Cate on the computer, then try again.' }
  return null
}

/** `opening`: the computer is connected, so a state that is not is the
 *  workspace's own. */
export function connectionOf(state: ConnectionState, version: string, update = NO_UPDATE, opening = false): MobileConnection {
  const status = connectionStatus(state, { startsRuntime: opening, version, requiredUpdate: update.required })
  const words = update.running
    ? { title: 'Updating Cate', text: 'The computer reconnects when the update finishes.' }
    : computerWords(state, version, update.required, opening) ?? { title: status?.title ?? '', text: status?.message ?? 'Connected' }
  const actions = [...new Set((update.running ? [] : status?.remedies ?? []).map((r) => MOBILE_ACTIONS[r]).filter((a): a is MobileConnectionAction => !!a))]
  return { kind: state.kind, ...words, actions, updating: update.running, usable: connectionUsable(state, update.required, update.running) }
}

function workspaceConnectionOf(client: MobileClient, connection: WorkspaceConnection | undefined): MobileConnection {
  if (!connection) return { kind: 'closed', title: 'Not open', text: 'This workspace is not open on this phone.', actions: [], updating: false, usable: false }
  const { machine } = connection
  const shown = connectionOf(connection.getState(), client.version, updateOf(client, machine), machine.getState().kind === 'connected')
  // Only a computer is forgotten; a workspace is its computer's.
  return { ...shown, actions: shown.actions.filter((action) => action !== 'forget') }
}

function canvasOfDoc(doc: WorkspaceDocument, canvasId: string | undefined, theme: Theme): MobileCanvas | null {
  const canvas = canvasId ? doc.canvases[canvasId] : undefined
  if (!canvas) return null
  return {
    id: canvas.id,
    nodes: Object.values(canvas.nodes).map((node) => ({ id: node.id, rect: { x: node.rect.origin.x, y: node.rect.origin.y, width: node.rect.size.width, height: node.rect.size.height }, panels: dockPanels(node.dock) })),
    ...canvasItemsOf(doc, canvas, theme),
  }
}

function worktreesOf(worktrees: readonly WorktreeMeta[], root: string, theme: Theme): MobileWorktree[] {
  return primaryFirst(worktrees, root).map((w) => {
    const color = worktreeColor(w.color, theme)
    return { id: w.id, label: worktreeLabel(w), color: color ? colorHex(color) : null, isPrimary: w.isPrimary }
  })
}

function panelsOf(doc: WorkspaceDocument, worktrees: readonly WorktreeMeta[], root: string, relationsEnabled: boolean, theme: Theme, tintEnabled: boolean): MobilePanel[] {
  return Object.values(doc.panels).map((panel) => {
    const definition = panelDefinition(panel.type)
    const typeLabel = definition?.label ?? panel.type
    const tint = panelWorktreeTint({ record: panel, parallel: worktrees, root, hooks: panelCheckoutHooks, theme, enabled: tintEnabled })
    return {
      id: panel.id,
      type: panel.type,
      typeLabel,
      icon: definition?.icon ?? '',
      title: panel.title || typeLabel,
      onCanvas: canvasOf(doc, panel.id),
      canvas: canvasOfDoc(doc, panel.canvasId, theme),
      ...relationFieldsOf(doc, panel, relationsEnabled),
      detail: definition?.describe?.(panel) ?? null,
      worktreeId: panelCheckout(panel, worktrees, root, panelCheckoutHooks)?.id ?? null,
      switchesWorktree: !!definition?.switchesWorktree,
      tint: tint ? colorHex(tint) : null,
    }
  })
}

/** The parts of the core the state is read from. */
export interface StateParts {
  agents: MobileAgents
  relations: MobileRelations
  computers: MobileComputers
  links: MobileLinks
  threads: MobileThreads
  appearance: MobileAppearance
}

export function snapshotOf(client: MobileClient, parts: StateParts): MobileCoreState {
  const { agents, relations, computers, links, threads, appearance } = parts
  const theme = appearance.theme()
  const { machines, entries } = client.machines.getSnapshot()
  const workspaces: MobileWorkspace[] = entries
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
        machine: entry.machine,
        root: entry.root,
        open: entry.open,
        connection: workspaceConnectionOf(client, connection),
        panels: doc ? panelsOf(doc, worktrees, root, relationsEnabled, theme, client.settings.get('worktreeTint')) : null,
        worktrees: worktreesOf(worktrees, root, theme),
        relations: relationsEnabled && doc ? relationsOf(doc) : [],
        relationsEnabled,
        agents: agents.agents(entry.id),
        others: connection ? otherClientsOf(entry.id).map((client) => ({ clientId: client.clientId, name: client.device.name, attentive: client.attentive })) : [],
      }
    })
  return {
    clientId: clientIdentity().clientId,
    machines: machines.map(({ key, name, state }) => {
      const machine = client.connections.machine(key)
      return { id: key, name, connection: connectionOf(state ?? { kind: 'connecting' }, client.version, updateOf(client, machine)), ...computers.facts(key) }
    }),
    workspaces,
    ...threads.snapshot(entries, workspaces),
    trustPrompt: trustStore.current(),
    linkOpenTarget: client.settings.get('linkOpenTarget'),
    linkPrompt: links.prompt(),
    theme: mobileThemeOf(theme),
    contextModes: CONTEXT_MODES,
  }
}

/** The least time between two pushes: one per frame. */
export const PUSH_MS = 16

/** Calls `onChange` (coalesced) whenever the snapshot may have changed. */
export function watchState(client: MobileClient, parts: StateParts, onChange: () => void): () => void {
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
    client.machines.subscribe(schedule),
    trustStore.subscribe(schedule),
    client.connections.subscribe(schedule),
    client.runtimeUpdates.subscribe(schedule),
    subscribeDocumentStores(schedule),
    parts.agents.subscribe(schedule),
    parts.relations.subscribe(schedule),
    parts.computers.subscribe(schedule),
    parts.links.subscribe(schedule),
    parts.threads.subscribe(schedule),
    parts.appearance.subscribe(schedule),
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

