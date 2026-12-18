// Window layouts (architecture 9.1): how this client arranges a window's
// panels. The document holds only which panels a window has; each client
// keeps its own dock tree per window, as device state. One rule reconciles a
// layout with the document's list: a panel in the window but not in the
// layout joins it (where this client's own drop or creation asked, else the
// active stack); a panel in the layout but no longer in the window leaves it,
// and emptied stacks and splits go. Splitting, reordering and resizing in a
// window are layout edits here, never document ops, and are not undoable.

import {
  canvasOf,
  canvasPanelOf,
  dockPanels,
  dockStacks,
  findDockNode,
  findStack,
  insertTab,
  normalizeRatios,
  placementOf,
  removeFromDock,
  setSplitRatios,
  splitBeside,
  stackOfPanel,
  type DockNode,
  type DockNodeId,
  type PanelId,
  type SplitId,
  type SplitSide,
  type StackId,
  type WindowId,
  type WorkspaceDocument,
} from '@workspace/document/contract'
import type { ClientStateStore } from './clientState'
import type { DocumentStore } from './store'

/** Where a panel goes in a window layout. */
export type LayoutSpot =
  /** A tab of the stack: after `after`, first when null, last when absent or
   *  when `after` is not in the stack. */
  | { to: 'stack'; stackId: StackId; after?: PanelId | null }
  /** A tab right after `panelId`, in its stack. */
  | { to: 'after'; panelId: PanelId }
  /** A new stack beside the stack or split `beside`: left/top before it,
   *  right/bottom after it. */
  | { to: 'split'; beside: DockNodeId; side: SplitSide }

/** Puts `panelId` at `spot`, moving it there when the layout has it. Null
 *  when the spot is not in the layout (or is gone once the panel left). */
export function placeInLayout(
  layout: DockNode | null,
  panelId: PanelId,
  spot: LayoutSpot,
  newId: () => string,
): DockNode | null {
  if (!layout) return null
  if (spot.to === 'after') {
    const stack = stackOfPanel(layout, spot.panelId)
    return stack ? placeInLayout(layout, panelId, { to: 'stack', stackId: stack.id, after: spot.panelId }, newId) : null
  }
  const current = stackOfPanel(layout, panelId)
  // Reordering inside its own stack never empties anything.
  if (current && spot.to === 'stack' && current.id === spot.stackId) {
    return spot.after === panelId ? layout : insertTab(layout, spot.stackId, panelId, spot.after)
  }
  let tree: DockNode | null = layout
  let beside = spot.to === 'split' ? spot.beside : null
  if (current) {
    const removal = removeFromDock(layout, panelId)
    tree = removal.dock
    while (beside && removal.collapsed.has(beside)) beside = removal.collapsed.get(beside)!
  }
  if (!tree) return null
  if (spot.to === 'stack') return findStack(tree, spot.stackId) ? insertTab(tree, spot.stackId, panelId, spot.after) : null
  if (!beside || !findDockNode(tree, beside)) return null
  return splitBeside(tree, beside, spot.side, { kind: 'stack', id: newId(), panels: [panelId] }, newId())
}

export interface ReconcileOptions {
  /** The stack a panel without a spot joins; the first stack when it is not
   *  in the layout. */
  active?: StackId | null
  /** Where this client asked for panels to land, by panel. */
  spots?: ReadonlyMap<PanelId, LayoutSpot>
  newId: () => string
}

/** The layout holding exactly `panels`, the window's list. Untouched when it
 *  already does. Panels that join come in list order. */
export function reconcileLayout(layout: DockNode | null, panels: readonly PanelId[], options: ReconcileOptions): DockNode | null {
  const wanted = new Set(panels)
  let tree = layout
  for (const panelId of dockPanels(layout)) {
    if (!wanted.has(panelId) && tree) tree = removeFromDock(tree, panelId).dock
  }
  const present = new Set(dockPanels(tree))
  for (const panelId of panels) {
    if (present.has(panelId)) continue
    const spot = options.spots?.get(panelId)
    const placed = spot ? placeInLayout(tree, panelId, spot, options.newId) : null
    if (placed) tree = placed
    else if (!tree) tree = { kind: 'stack', id: options.newId(), panels: [panelId] }
    else {
      const stack = (options.active && findStack(tree, options.active)) || dockStacks(tree)[0]
      tree = insertTab(tree, stack.id, panelId)
    }
    present.add(panelId)
  }
  return tree
}

// --- The store ---------------------------------------------------------------------

export type WindowLayouts = Readonly<Record<WindowId, DockNode | null>>

export interface WindowLayoutStore {
  /** The layouts of the windows this client arranges, reconciled with the
   *  document. */
  getSnapshot(): WindowLayouts
  subscribe(listener: () => void): () => void
  /** This client draws the window: from now on its layout is kept in step
   *  with the document and remembered on this device. */
  arrange(windowId: WindowId): void
  /** The window's layout; null for an empty window, one this client does not
   *  arrange, or before the first document arrives. */
  layoutOf(windowId: WindowId): DockNode | null
  /** Where this client shows a panel: its canvas node's stack, or its stack
   *  in the layout of the window it is in. */
  stackOf(panelId: PanelId): StackId | null
  /** Puts a panel at `spot` in a window's layout: now when the window has it,
   *  else when the document next brings it in (a drop or a new panel, before
   *  the op is proposed). A window this client does not arrange ignores it. */
  place(windowId: WindowId, panelId: PanelId, spot: LayoutSpot): void
  setRatios(windowId: WindowId, splitId: SplitId, ratios: number[]): void
  dispose(): void
}

export interface WindowLayoutStoreOptions {
  document: DocumentStore
  state: ClientStateStore
  /** The layouts this device remembered for the workspace. */
  saved?: WindowLayouts
  newId?: () => string
}

export function createWindowLayoutStore(options: WindowLayoutStoreOptions): WindowLayoutStore {
  const { document, state } = options
  const newId = options.newId ?? (() => globalThis.crypto.randomUUID())
  const saved = options.saved ?? {}
  const arranged = new Set<WindowId>()
  let layouts: Record<WindowId, DockNode | null> = {}
  /** Spots waiting for the op that brings their panel in, by panel. */
  let spots = new Map<PanelId, { windowId: WindowId; spot: LayoutSpot }>()
  const listeners = new Set<() => void>()

  const notify = () => {
    for (const listener of [...listeners]) {
      try { listener() } catch { /* isolate listeners */ }
    }
  }

  /** The stack a panel without a spot joins: the focused panel's, or that of
   *  the canvas panel whose canvas holds the focused panel. */
  const activeStack = (doc: WorkspaceDocument, layout: DockNode | null): StackId | null => {
    const focused = state.getSnapshot().focusedPanelId
    if (!focused || !layout) return null
    const canvasId = canvasOf(doc, focused)
    const holder = canvasId ? canvasPanelOf(doc, canvasId)?.id : focused
    return holder ? stackOfPanel(layout, holder)?.id ?? null : null
  }

  const reconcile = (windowId: WindowId, doc: WorkspaceDocument, base: DockNode | null): DockNode | null => {
    const panels = doc.windows[windowId]?.panels ?? []
    const mine = new Map([...spots].filter(([, s]) => s.windowId === windowId).map(([id, s]) => [id, s.spot]))
    return reconcileLayout(base, panels, { active: activeStack(doc, base), spots: mine, newId })
  }

  const sync = () => {
    if (!document.isSynced()) return
    const doc = document.getSnapshot()
    let next = layouts
    for (const windowId of arranged) {
      const base = windowId in layouts ? layouts[windowId] : saved[windowId] ?? null
      const layout = reconcile(windowId, doc, base)
      if (layout !== layouts[windowId] || !(windowId in layouts)) next = { ...next, [windowId]: layout }
    }
    // A spot is for the op proposed right after it; one that did not land
    // there is stale.
    spots = new Map()
    if (next === layouts) return
    layouts = next
    notify()
  }

  const edit = (windowId: WindowId, layout: DockNode | null) => {
    if (layout === layouts[windowId]) return
    layouts = { ...layouts, [windowId]: layout }
    notify()
  }

  const stopDocument = document.subscribe(sync)

  return {
    getSnapshot: () => layouts,
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    arrange(windowId) {
      if (arranged.has(windowId)) return
      arranged.add(windowId)
      sync()
    },
    layoutOf: (windowId) => layouts[windowId] ?? null,
    stackOf(panelId) {
      const placement = placementOf(document.getSnapshot(), panelId)
      if (!placement) return null
      if (placement.kind === 'node') return placement.stackId
      return stackOfPanel(layouts[placement.windowId], panelId)?.id ?? null
    },
    place(windowId, panelId, spot) {
      if (!arranged.has(windowId)) return
      const layout = layouts[windowId] ?? null
      if (dockPanels(layout).includes(panelId)) {
        const placed = placeInLayout(layout, panelId, spot, newId)
        if (placed) edit(windowId, placed)
        return
      }
      spots.set(panelId, { windowId, spot })
    },
    setRatios(windowId, splitId, ratios) {
      const layout = layouts[windowId]
      const split = layout ? findDockNode(layout, splitId) : null
      if (!layout || split?.kind !== 'split' || split.children.length !== ratios.length) return
      if (!ratios.every((r) => Number.isFinite(r) && r > 0)) return
      edit(windowId, setSplitRatios(layout, splitId, normalizeRatios(ratios)))
    },
    dispose() {
      stopDocument()
      listeners.clear()
    },
  }
}
