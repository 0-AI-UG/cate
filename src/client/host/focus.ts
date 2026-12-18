// Attention on this client (client state, section 5): which panel is focused
// and which tab each stack shows. Placement for new panels and routing of
// shortcuts derive from these.

import { dockOf, dockStacks, placementOf, type DockNode, type DockStack, type PanelId, type WorkspaceDocument } from '@workspace/document/contract'
import { clientStateFor, documentStoreFor, windowLayoutsFor, type ClientState } from '@client/document'

/** The tab a stack shows: the client's choice while it is still in the
 *  stack, else the first tab. */
export function activeTabOf(activeTabs: ClientState['activeTabs'], stack: DockStack): PanelId {
  const chosen = activeTabs[stack.id]
  return chosen && stack.panels.includes(chosen) ? chosen : stack.panels[0]
}

/** The panel a dock shows first, its leaf: the shown tab of its first
 *  stack (what a canvas node stands for). */
export function dockLeaf(dock: DockNode | null | undefined, activeTabs: ClientState['activeTabs'] = {}): PanelId | null {
  const stack = dockStacks(dock)[0]
  return stack ? activeTabOf(activeTabs, stack) ?? null : null
}

export function focusPanel(workspaceId: string, panelId: PanelId | null): void {
  clientStateFor(workspaceId)?.focus(panelId)
}

export function focusedPanelId(workspaceId: string): PanelId | null {
  return clientStateFor(workspaceId)?.getSnapshot().focusedPanelId ?? null
}

/** Makes `panelId` the shown tab of its stack and focuses it, where it is:
 *  a tab click, a new panel, a drop. To bring a panel on screen from
 *  elsewhere (other tabs, a canvas node out of view), use `revealPanel`. */
export function activatePanel(workspaceId: string, panelId: PanelId): boolean {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const state = clientStateFor(workspaceId)
  if (!state || !doc || !placementOf(doc, panelId)) return false
  // No stack here: the panel is in a window this client does not draw.
  const stackId = windowLayoutsFor(workspaceId)?.stackOf(panelId)
  if (stackId) state.setActiveTab(stackId, panelId)
  state.focus(panelId)
  return true
}

/** The leaf that owns attention. Focus on a canvas panel descends into its
 *  active node's shown tab (a selection without one leaves the canvas the
 *  leaf); any other focused panel is the leaf. */
export function focusedLeafIn(doc: WorkspaceDocument, state: ClientState): PanelId | null {
  const focused = state.focusedPanelId
  if (!focused) return null
  const canvasId = doc.panels[focused]?.canvasId
  if (!canvasId) return doc.panels[focused] ? focused : null
  const nodeId = state.selection[canvasId]?.active
  if (!nodeId) return focused
  return dockLeaf(dockOf(doc, { canvasId, nodeId }), state.activeTabs) ?? focused
}

export function focusedLeafPanelId(workspaceId: string): PanelId | null {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const state = clientStateFor(workspaceId)?.getSnapshot()
  return doc && state ? focusedLeafIn(doc, state) : null
}

/** Where a new panel goes when nothing else says: beside the focused leaf
 *  (a canvas's active node rather than the canvas panel). Every "new panel"
 *  request without its own place (actions, the palette, opening files and
 *  terminals, worktree launches) asks here. */
export function newPanelNear(workspaceId: string): PanelId | undefined {
  return focusedLeafPanelId(workspaceId) ?? undefined
}
