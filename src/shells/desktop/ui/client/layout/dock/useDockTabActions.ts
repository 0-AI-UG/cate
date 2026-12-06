// What a dock stack's tabs do: select, rename, close, the tab and tab bar
// menus, new tab and split. Selection is client state; everything else is a
// document op. A tab's menu is the panel's menu (`showPanelMenu`) with this
// stack's items added; closing goes through client/host's close (the bulk
// question, then each panel's close guard).

import React, { useCallback, useEffect, useRef, useState } from 'react'
import {
  dockPanels,
  isCanvasDock,
  type DockRef,
  type DockStack,
  type PanelId,
  type PlaceTarget,
} from '@workspace/document/contract'
import type { ContextMenuItem } from '@kernel/interaction/contract'
import { clientUi } from '@kernel/interaction'
import { useWorkspaceRoot } from '../../connections'
import { clientStateFor, documentStoreFor } from '@client/document'
import {
  closePanel,
  closePanels,
  createPanel,
  creatableDefinitions,
  creationMenuItems,
  creationPick,
  newId,
  worktreeChoices,
  type CreationPick,
  onPanelRenameRequest,
  panelRowLabel,
  placeholderDefinition,
  renamePanel,
} from '@client/host'
import { showPanelMenu } from '../../host/panelMenu'
import { DOCK_ACTIONS } from './actions'

export interface DockTabActionsParams {
  workspaceId: string
  dock: DockRef
  stack: DockStack
  activePanelId: PanelId | undefined
  canSplit?: () => boolean
}

/** Panels of the canvas nodes selected with the one this dock belongs to;
 *  null unless several nodes are selected. */
function multiSelectionPanels(workspaceId: string, dock: DockRef): PanelId[] | null {
  if (!isCanvasDock(dock)) return null
  const selection = clientStateFor(workspaceId)?.getSnapshot().selection[dock.canvasId]?.nodes ?? []
  if (selection.length < 2 || !selection.includes(dock.nodeId)) return null
  const canvas = documentStoreFor(workspaceId)?.getSnapshot().canvases[dock.canvasId]
  return selection.flatMap((nodeId) => dockPanels(canvas?.nodes[nodeId]?.dock))
}

export function useDockTabActions({ workspaceId, dock, stack, activePanelId, canSplit }: DockTabActionsParams) {
  const root = useWorkspaceRoot(workspaceId)
  const onCanvas = isCanvasDock(dock)
  const setActiveTab = useCallback((panelId: PanelId) => {
    clientStateFor(workspaceId)?.setActiveTab(stack.id, panelId)
  }, [workspaceId, stack.id])

  const handleTabClick = useCallback((panelId: PanelId) => {
    const state = clientStateFor(workspaceId)
    state?.setActiveTab(stack.id, panelId)
    state?.focus(panelId)
  }, [workspaceId, stack.id])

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
  /** A new panel of `type` as a tab or split of this stack, in the active
   *  tab's checkout unless `options` name one. */
  const createPanelOfType = useCallback((type: string, at: 'tab' | 'split', options: CreationPick['options'] = {}) => {
    const doc = documentStoreFor(workspaceId)?.getSnapshot()
    if (!doc) return
    const target: PlaceTarget = at === 'tab'
      ? { to: 'stack', dock, stackId: stack.id }
      : { to: 'split', dock, beside: stack.id, side: 'right', stackId: newId(), splitId: newId() }
    const origin = activePanelId ? doc.panels[activePanelId] : undefined
    createPanel(workspaceId, type, { at: target, worktreeId: origin?.worktreeId, ...options })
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
  const closeMany = useCallback((ids: string[]) => closePanels(workspaceId, ids), [workspaceId])

  /** Several canvas nodes selected: every menu collapses to the bulk close. */
  const showMultiSelectionMenu = useCallback(async (): Promise<boolean> => {
    const panels = multiSelectionPanels(workspaceId, dock)
    if (!panels) return false
    const id = await showMenu([{ id: 'close-all', label: 'Close All' }])
    if (id === 'close-all') await closeMany(panels)
    return true
  }, [workspaceId, dock, closeMany])

  const showCloseAll = !onCanvas

  const handleTabContextMenu = useCallback(async (e: React.MouseEvent, panelId: string) => {
    e.preventDefault()
    e.stopPropagation()
    if (await showMultiSelectionMenu()) return
    // Split, maximize and the other closes are the dock's actions (actions.ts),
    // in every panel menu.
    const id = await showPanelMenu(workspaceId, panelId, {
      extra: showCloseAll ? [[{ id: 'close-all', label: 'Close All' }]] : [],
      rename: () => beginRename(panelId),
    })
    if (id === 'close-all') await closeMany([...stack.panels])
  }, [showMultiSelectionMenu, workspaceId, stack.panels, showCloseAll, beginRename, closeMany])

  const handleTabBarContextMenu = useCallback(async (e: React.MouseEvent) => {
    if (e.target !== e.currentTarget) return
    e.preventDefault()
    if (await showMultiSelectionMenu()) return
    const worktrees = worktreeChoices(doc(workspaceId)?.worktrees, root)
    const creatable = creatableDefinitions({ onCanvas })
    const groups: ContextMenuItem[][] = [
      [{ label: 'New Tab', submenu: creationMenuItems(creatable, worktrees, (definition) => definition.label) }],
      ...(activePanelId ? [[{ id: 'splitRight', label: DOCK_ACTIONS.splitRight.title, action: 'splitRight', enabled: canSplit?.() ?? true }]] : []),
    ]
    if (showCloseAll) groups.push([{ id: 'close-all', label: 'Close All', enabled: stack.panels.length > 0 }])
    const menu = groups.flatMap((group, i) => (i === 0 ? group : [{ type: 'separator' } as ContextMenuItem, ...group]))
    const id = await showMenu(menu)
    if (!id) return
    if (id === 'splitRight') { splitPanel(); return }
    if (id === 'close-all') { await closeMany([...stack.panels]); return }
    const pick = creationPick(id, worktrees)
    if (pick) createPanelOfType(pick.type, 'tab', pick.options)
  }, [showMultiSelectionMenu, workspaceId, root, onCanvas, canSplit, activePanelId, showCloseAll, stack.panels, splitPanel, closeMany, createPanelOfType])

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
