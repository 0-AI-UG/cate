// A pick in the list of panel types (`SurfaceChoiceList`): a type created in
// a checkout asks which one when the workspace has several, in the creation
// menu's own entries.

import { clientUi } from '@kernel/interaction'
import type { MenuAnchor } from '@kernel/interaction/contract'
import { tryRuntimeFor } from '@kernel/rpc/client'
import { cachedWorkspaceRoot } from '@client/connections'
import { documentStoreFor } from '@client/document'
import { creationMenuItems, creationPick, panelDefinition, worktreeChoices, type CreationPick } from '@client/host'

/** What to create for the picked `type`; null when the person dismissed the
 *  question. */
export async function pickCreation(workspaceId: string, type: string, anchor: MenuAnchor): Promise<CreationPick | null> {
  const definition = panelDefinition(type)
  if (!definition) return null
  const worktrees = worktreeChoices(documentStoreFor(workspaceId)?.getSnapshot().worktrees, cachedWorkspaceRoot(tryRuntimeFor(workspaceId)))
  const [item] = creationMenuItems([definition], worktrees)
  const id = item.submenu ? await clientUi().showContextMenu(item.submenu, { anchor }) : item.id ?? null
  return creationPick(id, worktrees)
}
