// Where canvas focus meets panel focus. There are two kinds of focus, each
// with one owner:
//
//   - The canvas's active node: the lead of an active selection
//     (selection.ts, `focusedNodeId`), held by the canvas view store. It
//     decides what the canvas draws as focused (emphasis.ts) and which node
//     shows the relation port.
//   - The focused panel: the client state's `focusedPanelId`, app-wide. It
//     decides where keys go and which panel session is focused.
//
// Focus flows one way, canvas to client, and only through this file:
//   - activating a node (a click, focusNode, focusAndCenter) focuses its
//     preferred leaf: the pane last pressed inside it, else its visible tab;
//   - a press inside an active node focuses the pane it landed in;
//   - a tab switch or close inside the active node focuses the new tab;
//   - when the selection loses its active node, focus held by a panel on
//     this canvas returns to the canvas panel (`releaseCanvasFocus`).
// Code that wants a panel on a canvas focused activates its node through the
// canvas view store; it never sets `focusedPanelId` for it directly.

import { useCallback, useEffect, useRef } from 'react'
import { clientStateFor } from '@client/document'
import { canvasOf, canvasPanelOf, dockPanels, findStack, type NodeId, type PanelId, type WorkspaceDocument } from '@workspace/document/contract'
import { activeNodePanelId, type CanvasClientStateSink, type CanvasViewStore } from './store'

/** The selection lost its active node: focus held by a panel on `canvasId`
 *  returns to the canvas panel showing it. */
export function releaseCanvasFocus(doc: WorkspaceDocument, canvasId: string, sink: CanvasClientStateSink): void {
  const focused = sink.getSnapshot().focusedPanelId
  const host = canvasPanelOf(doc, canvasId)
  if (host && focused && canvasOf(doc, focused) === canvasId) sink.focus(host.id)
}

/** A node's side of the flow: activating it, presses inside it and tab
 *  changes while it is active. */
export function useNodeFocus({ store, workspaceId, nodeId, isFocused, activePanelId }: {
  store: CanvasViewStore
  workspaceId: string
  nodeId: NodeId
  isFocused: boolean
  activePanelId: PanelId | null
}) {
  // The pane last pressed inside a split node: the first stack's tab is not
  // always what the user is working in.
  const pressedLeafRef = useRef<PanelId | null>(null)

  const preferredLeaf = useCallback((): PanelId | null => {
    const current = store.getState().nodes[nodeId]
    if (!current) return null
    const pressed = pressedLeafRef.current
    if (pressed && dockPanels(current.dock).includes(pressed)) return pressed
    pressedLeafRef.current = null
    return activeNodePanelId(current.dock, clientStateFor(workspaceId)?.getSnapshot().activeTabs)
  }, [store, nodeId, workspaceId])

  const focusThisNode = useCallback(() => {
    store.getState().focusNode(nodeId)
    const leaf = preferredLeaf()
    if (leaf) clientStateFor(workspaceId)?.focus(leaf)
  }, [store, nodeId, preferredLeaf, workspaceId])

  // Every press records the pane it landed in and points focus at it, so
  // moving between panes of a focused node moves the focused panel too.
  const recordPressedLeaf = useCallback((target: EventTarget | null) => {
    const el = target as HTMLElement | null
    const stackId = el?.closest?.<HTMLElement>('[data-dock-stack-id]')?.dataset.dockStackId
    const current = store.getState().nodes[nodeId]
    if (!stackId || !current) return
    const stack = findStack(current.dock, stackId)
    const clicked = el?.closest?.<HTMLElement>('[data-tab-panel-id]')?.dataset.tabPanelId
    const activeTab = stack ? clientStateFor(workspaceId)?.getSnapshot().activeTabs[stack.id] : undefined
    const leaf = clicked ?? (activeTab && stack?.panels.includes(activeTab) ? activeTab : stack?.panels[0])
    if (!leaf) return
    pressedLeafRef.current = leaf
    clientStateFor(workspaceId)?.focus(leaf)
  }, [store, nodeId, workspaceId])

  // While active, a tab switch or close in the node moves focus to the new
  // visible panel.
  const lastActiveRef = useRef(activePanelId)
  useEffect(() => {
    const changed = lastActiveRef.current !== activePanelId
    lastActiveRef.current = activePanelId
    if (changed) pressedLeafRef.current = null
    if (!isFocused) return
    const leaf = preferredLeaf()
    if (leaf && (changed || clientStateFor(workspaceId)?.getSnapshot().focusedPanelId !== leaf)) {
      clientStateFor(workspaceId)?.focus(leaf)
    }
  }, [isFocused, activePanelId, preferredLeaf, workspaceId])

  return { preferredLeaf, focusThisNode, recordPressedLeaf }
}
