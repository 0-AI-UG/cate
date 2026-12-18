// Creating panels from the client (13.5): the record is built through the
// type's definition with a client-side kit and goes to the runtime as one
// `addPanel` op with its placement. Ids are made here, so nothing is renamed
// when the runtime confirms.

import { canvasOf, canvasPanelOf, createDocument, type PanelId, type PanelType } from '@workspace/document/contract'
import { buildPanel, createPanelKit, placeTargetFor, settleNewPanel, type PanelCreateOptions, type PanelKit } from '@panels/framework/contract'
import { inheritWorktree, type InheritedWorktree } from '@workspace/repository/contract'
import { documentStoreFor, windowLayoutsFor, type LayoutSpot } from '@client/document'
import { panelCheckoutHooks, panelDefinition } from './definitions'
import { activatePanel } from './focus'

export const newId = (): string => globalThis.crypto.randomUUID()

/** The kit a definition's `create` gets on this client. `add` proposes the op
 *  to the workspace's document mirror (applied locally at once). A panel that
 *  goes into a window shows at `spot` in this client's layout, else right
 *  after `near` (or the canvas panel whose canvas holds `near`). */
export function clientPanelKit(workspaceId: string, spot?: LayoutSpot): PanelKit {
  return createPanelKit({
    document: () => documentStoreFor(workspaceId)?.getSnapshot() ?? createDocument(),
    newId,
    definitionOf(type) {
      const definition = panelDefinition(type)
      if (!definition) throw new Error(`unknown panel type ${type}`)
      return definition
    },
    add(record, placement = {}) {
      const store = documentStoreFor(workspaceId)
      const definition = panelDefinition(record.type)
      if (!store || !definition) return null
      const doc = store.getSnapshot()
      const at = placeTargetFor(doc, definition, placement, newId)
      if (at.to === 'window') {
        const near = placement.near
        const canvasId = near ? canvasOf(doc, near) : null
        const after = canvasId ? canvasPanelOf(doc, canvasId)?.id : near
        const where = spot ?? (after ? { to: 'after' as const, panelId: after } : null)
        if (where) windowLayoutsFor(workspaceId)?.place(at.windowId, record.id, where)
      }
      const result = store.propose({ kind: 'addPanel', record, at })
      return result.ok ? record.id : null
    },
  })
}

/** Creates a panel of `type` in the workspace and returns its id, or null
 *  when the type is unknown or the placement failed. A new panel starts in
 *  the worktree the options name, else the one of the bound area it lands
 *  in, else the one of `near`. It becomes the focused panel and the active
 *  tab of its stack. `spot` says where it shows in this client's window
 *  layout when it goes into a window. */
export function createPanel(
  workspaceId: string,
  type: PanelType | string,
  { spot, ...options }: PanelCreateOptions & { spot?: LayoutSpot } & Record<string, unknown> = {},
): PanelId | null {
  const definition = panelDefinition(type)
  if (!definition) return null
  const kit = clientPanelKit(workspaceId, spot as LayoutSpot | undefined)
  const settled = settleNewPanel(kit.document(), definition, options, newId)
  const nearRecord = options.near ? kit.document().panels[options.near] : undefined
  const worktreeId = settled.worktreeId ?? nearRecord?.worktreeId
  const withWorktree = worktreeId ? { ...settled, worktreeId } : settled
  const id = buildPanel(definition, withWorktree, kit)
  if (id) activatePanel(workspaceId, id)
  return id
}

/** The checkout a new panel made from `panelId` works in: its worktree, and
 *  the folder it works in where its type follows its own checkout. */
export function inheritedCheckout(workspaceId: string, panelId: PanelId | null | undefined): InheritedWorktree {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  if (!doc || !panelId) return {}
  return inheritWorktree(doc.panels[panelId], Object.values(doc.worktrees), panelCheckoutHooks)
}
