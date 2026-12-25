// What a dock stack's tabs do: select, rename, close, the tab and tab bar
// menus, new tab and split. Selection is client state; everything else is a
// document op. A tab's menu is the panel's menu (`showPanelMenu`) with this
// stack's items added; closing goes through client/host's close (the bulk
// question, then each panel's close guard).

import React, { useCallback, useEffect, useRef, useState } from 'react'
import { areaWorktreeAt, inheritedAt, isCanvasDock,
  type DockRef,
  type DockStack,
  type PanelId,
  type PlaceTarget } from '@workspace/document/contract'
import type { ContextMenuItem } from '@kernel/interaction/contract'
import { actionSpec, clientUi } from '@kernel/interaction'
import { useWorkspaceRoot } from '../../connections'
import { clientStateFor, documentStoreFor, type LayoutSpot } from '@client/document'
import {
  activatePanel,
  canRunAction,
  closePanel,
  createPanel,
  creatableDefinitions,
  creationMenuItems,
  creationPick,
  inheritedCheckout,
  newId,
  worktreeChoices,
  type CreationPick,
  onPanelRenameRequest,
  panelRowLabel,
  placeholderDefinition,
  renamePanel,
  runAction,
} from '@client/host'
import { showPanelMenu } from '../../host/panelMenu'

export interface DockTabActionsParams {
  workspaceId: string
  dock: DockRef
  stack: DockStack
  activePanelId: PanelId | undefined
  canSplit?: () => boolean
}

/** Whether the canvas node of this dock is selected with others, or with
 *  canvas items. */
function inMultiSelection(workspaceId: string, dock: Extract<DockRef, { canvasId: string }>): boolean {
  const selection = clientStateFor(workspaceId)?.getSnapshot().selection[dock.canvasId]
  return !!selection && selection.nodes.length + selection.items.length > 1 && selection.nodes.includes(dock.nodeId)
}

export function useDockTabActions({ workspaceId, dock, stack, activePanelId, canSplit }: DockTabActionsParams) {
  const root = useWorkspaceRoot(workspaceId)
  const onCanvas = isCanvasDock(dock)
  const setActiveTab = useCallback((panelId: PanelId) => {
    clientStateFor(workspaceId)?.setActiveTab(stack.id, panelId)
  }, [workspaceId, stack.id])

  const handleTabClick = useCallback((panelId: PanelId) => {
    activatePanel(workspaceId, panelId)
  }, [workspaceId])

  // --- Inline rename ---------------------------------------------------------
  const [renameId, setRenameId] = useState<string | null>(null)
  const [renameValue, setRenameValue] = useState('')
  const renameInputRef = useRef<HTMLInputElement | null>(null)
  useEffect(() => {
    if (renameId && renameInputRef.current) {
      renameInputRef.current.focus()
      renameInputRef.current.select()
    }
  }, [renameId])
  const beginRename = useCallback((panelId: string) => {
    const record = documentStoreFor(workspaceId)?.getSnapshot().panels[panelId]
    setRenameValue(record ? panelRowLabel(record) : '')
    setRenameId(panelId)
  }, [workspaceId])
  const commitRename = useCallback((panelId: string) => {
    renamePanel(workspaceId, panelId, renameValue)
    setRenameId(null)
  }, [renameValue, workspaceId])
  useEffect(() => onPanelRenameRequest((ws, panelId) => {
    if (ws === workspaceId && stack.panels.includes(panelId)) beginRename(panelId)
  }), [workspaceId, stack.panels, beginRename])

  // --- Create -----------------------------------------------------------------
  /** A new panel of `type` as a tab or split of this stack, in the checkout
   *  `options` name, else of the bound area the stack is in, else of the active
   *  tab. */
  const createPanelOfType = useCallback((type: string, at: 'tab' | 'split', options: CreationPick['options'] = {}) => {
    const doc = documentStoreFor(workspaceId)?.getSnapshot()
    if (!doc) return
    const { worktreeId } = inheritedCheckout(workspaceId, activePanelId)
    if (isCanvasDock(dock)) {
      const target: PlaceTarget = at === 'tab'
        ? { to: 'stack', dock, stackId: stack.id }
        : { to: 'split', dock, beside: stack.id, side: 'right', stackId: newId(), splitId: newId() }
      createPanel(workspaceId, type, { at: target, ...inheritedAt(doc, target, { worktreeId }), ...options })
      return
    }
    // A window: the panel joins it, and this client's layout shows it here.
    const spot: LayoutSpot = at === 'tab' ? { to: 'stack', stackId: stack.id } : { to: 'split', beside: stack.id, side: 'right' }
    createPanel(workspaceId, type, { at: { to: 'window', windowId: dock.windowId }, spot, worktreeId, ...options })
  }, [workspaceId, dock, stack.id, activePanelId])

  /** A new tab: the placeholder, which becomes the type the user picks. */
  const newTab = useCallback(() => {
    const type = placeholderDefinition({ onCanvas })?.type
    if (type) createPanelOfType(type, 'tab')
  }, [createPanelOfType, onCanvas])

  const splitPanel = useCallback(() => {
    if (canSplit && !canSplit()) return
    const type = placeholderDefinition({ onCanvas })?.type ?? doc(workspaceId)?.panels[activePanelId ?? '']?.type
    if (type) createPanelOfType(type, 'split')
  }, [createPanelOfType, canSplit, onCanvas, workspaceId, activePanelId])

  // --- Close and menus ----------------------------------------------------------
  const closeOne = useCallback((panelId: string) => { void closePanel(workspaceId, panelId) }, [workspaceId])

  /** Several things selected on the canvas: every menu collapses to closing them
   *  (the canvas's `deleteSelection`). */
  const showMultiSelectionMenu = useCallback(async (): Promise<boolean> => {
    if (!isCanvasDock(dock) || !inMultiSelection(workspaceId, dock)) return false
    const context = { workspaceId, canvasId: dock.canvasId }
    const id = await showMenu([actionItem('deleteSelection')])
    if (id) await runAction(id, context)
    return true
  }, [workspaceId, dock])

  const handleTabContextMenu = useCallback(async (e: React.MouseEvent, panelId: string) => {
    e.preventDefault()
    e.stopPropagation()
    if (await showMultiSelectionMenu()) return
    // Split, maximize and the closes are the dock's actions (actions.ts), in
    // every panel menu.
    await showPanelMenu(workspaceId, panelId, { rename: () => beginRename(panelId) })
  }, [showMultiSelectionMenu, workspaceId, beginRename])

  const handleTabBarContextMenu = useCallback(async (e: React.MouseEvent) => {
    if (e.target !== e.currentTarget) return
    e.preventDefault()
    if (await showMultiSelectionMenu()) return
    const now = doc(workspaceId)
    const worktrees = worktreeChoices(now?.worktrees, root)
    const inBoundArea = !!now && isCanvasDock(dock) && !!areaWorktreeAt(now, { to: 'stack', dock, stackId: stack.id })
    const creatable = creatableDefinitions({ onCanvas })
    // The dock's actions on the shown tab's stack, as its panel menu has them.
    const context = { workspaceId, ...(activePanelId ? { panelId: activePanelId } : {}) }
    const actions = activePanelId
      ? (['splitRight', 'closeAllTabs'] as const).filter((id) => canRunAction(id, context)).map(actionItem)
      : []
    const groups: ContextMenuItem[][] = [
      [{ label: 'New Tab', submenu: creationMenuItems(creatable, worktrees, { label: (definition) => definition.label, inBoundArea }) }],
      ...actions.map((item) => [item]),
    ]
    const menu = groups.flatMap((group, i) => (i === 0 ? group : [{ type: 'separator' } as ContextMenuItem, ...group]))
    const id = await showMenu(menu)
    if (!id) return
    if (await runAction(id, context)) return
    const pick = creationPick(id, worktrees)
    if (pick) createPanelOfType(pick.type, 'tab', pick.options)
  }, [showMultiSelectionMenu, workspaceId, dock, stack.id, root, onCanvas, activePanelId, createPanelOfType])

  return {
    renameId,
    renameValue,
    renameInputRef,
    setRenameValue,
    setRenameId,
    commitRename,
    beginRename,
    handleTabClick,
    handleTabContextMenu,
    handleTabBarContextMenu,
    newTab,
    splitPanel,
    setActiveTab,
    closePanel: closeOne,
  }
}

function doc(workspaceId: string) {
  return documentStoreFor(workspaceId)?.getSnapshot() ?? null
}

function showMenu(items: ContextMenuItem[]): Promise<string | null> {
  return clientUi().showContextMenu(items)
}

/** A menu item that runs the declared action `id` (its title, and its key). */
function actionItem(id: string): ContextMenuItem {
  return { id, label: actionSpec(id)?.title ?? id, action: id }
}
