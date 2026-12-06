// What an empty main window shows: the logo the opening surface showed and
// the panel types this client can open, as the chooser a split's "Open a
// surface" placeholder shows. A pick creates the panel as the window's first
// tab; a type created in a checkout asks which one when the workspace has
// several (the creation menu's worktree entries). No grid: it would read as a
// canvas.

import React from 'react'
import { clientUi } from '@kernel/interaction'
import type { MenuAnchor } from '@kernel/interaction/contract'
import { CateLogo } from '../../../kernel/interaction'
import { useWorkspaceRoot } from '../../connections'
import { documentStoreFor } from '@client/document'
import { SurfaceChoiceList } from './SurfaceChoiceList'
import { createPanel, creatableDefinitions, creationMenuItems, creationPick, panelDefinition, worktreeChoices } from '@client/host'

export function EmptyDockChooser({ workspaceId }: { workspaceId: string }): JSX.Element {
  const root = useWorkspaceRoot(workspaceId)
  const choices = creatableDefinitions()
  const pick = async (type: string, anchor: MenuAnchor) => {
    const definition = panelDefinition(type)
    if (!definition) return
    const worktrees = worktreeChoices(documentStoreFor(workspaceId)?.getSnapshot().worktrees, root)
    const [item] = creationMenuItems([definition], worktrees)
    const id = item.submenu ? await clientUi().showContextMenu(item.submenu, { anchor }) : item.id ?? null
    const chosen = creationPick(id, worktrees)
    if (chosen) createPanel(workspaceId, chosen.type, chosen.options)
  }
  return (
    <div data-empty-workspace-dock className="relative h-full min-h-0 w-full isolate bg-surface-0">
      <div className="relative flex h-full min-h-0 flex-col overflow-y-auto p-4">
        <div className="m-auto flex w-full max-w-xs flex-col items-center gap-5 py-4">
          <CateLogo size={61} className="shrink-0 text-muted opacity-60" aria-hidden="true" />
          <SurfaceChoiceList choices={choices} onPick={(type, anchor) => { void pick(type, anchor) }} />
        </div>
      </div>
    </div>
  )
}
