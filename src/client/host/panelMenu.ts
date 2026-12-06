// A panel's context menu, the same wherever the panel is offered (its tab,
// its sidebar row): items panel views contribute for their panel, then the
// declared actions offered in the `panel` context menu that can run on it
// (separated by their menu bar group), then any items of the surface asking
// (a dock adds its stack's). Every panel menu is built and run here.

import type { ContextMenuItem } from '@kernel/interaction/contract'
import { declaredActions } from '@kernel/interaction'
import type { PanelId, PanelRecord } from '@workspace/document/contract'
import { documentStoreFor } from '@client/document'
import { answeringRename, canRunAction, runAction, type ActionContext } from './actions'

export interface PanelMenuContext {
  workspaceId: string
  record: PanelRecord
}

/** Items a panel view adds to its panels' menus (copy a path, fit a
 *  terminal). */
export interface PanelMenuContribution {
  /** Items shown first, in order; ids must be unique across providers. */
  items(context: PanelMenuContext): ContextMenuItem[]
  /** Runs a chosen item; returns true when it was this provider's. */
  run(id: string, context: PanelMenuContext): boolean | Promise<boolean>
}

const contributions: PanelMenuContribution[] = []

export function registerPanelMenuItems(contribution: PanelMenuContribution): () => void {
  contributions.push(contribution)
  return () => {
    const index = contributions.indexOf(contribution)
    if (index >= 0) contributions.splice(index, 1)
  }
}

function menuContext(workspaceId: string, panelId: PanelId): PanelMenuContext | null {
  const record = documentStoreFor(workspaceId)?.getSnapshot().panels[panelId]
  return record ? { workspaceId, record } : null
}

/** The declared actions a panel's menu offers that can run on it, in groups. */
function actionGroups(context: ActionContext): ContextMenuItem[][] {
  const groups: ContextMenuItem[][] = []
  let group: string | undefined
  for (const { id, spec } of declaredActions()) {
    if (!spec.contextMenus?.includes('panel') || !canRunAction(id, context)) continue
    if (groups.length === 0 || spec.menu?.group !== group) groups.push([])
    group = spec.menu?.group
    groups[groups.length - 1].push({ id, label: spec.title, action: id })
  }
  return groups
}

/** The panel's menu; `extra` groups (the asking surface's own items) go
 *  last. Empty for an unknown panel. */
export function panelMenuItems(workspaceId: string, panelId: PanelId, extra: readonly ContextMenuItem[][] = []): ContextMenuItem[] {
  const context = menuContext(workspaceId, panelId)
  if (!context) return []
  const groups = [
    contributions.flatMap((contribution) => contribution.items(context)),
    ...actionGroups({ workspaceId, panelId }),
    ...extra,
  ].filter((group) => group.length > 0)
  return groups.flatMap((group, index) => (index === 0 ? group : [{ type: 'separator' as const }, ...group]))
}

/** Runs a picked item of `panelMenuItems` that is a contribution's or an
 *  action's; false for anything else (the surface's own items). `rename`
 *  edits the title in place on the asking surface. */
export async function runPanelMenuItem(workspaceId: string, panelId: PanelId, id: string, options: { rename?: () => void } = {}): Promise<boolean> {
  const context = menuContext(workspaceId, panelId)
  if (!context) return false
  for (const contribution of [...contributions]) {
    if (await contribution.run(id, context)) return true
  }
  return answeringRename(workspaceId, panelId, options.rename, () => runAction(id, { workspaceId, panelId }))
}
