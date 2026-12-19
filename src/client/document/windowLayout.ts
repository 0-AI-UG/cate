// Window layouts (architecture 9.1): how this client arranges a window's
// panels. The document holds only which panels a window has; each client
// keeps its own dock tree per window, as device state. One rule reconciles a
// layout with the document's list: a panel in the window but not in the
// layout joins it (where this client's own drop asked, else right after the
// panel before it in the list); a panel in the layout but no longer in the window leaves it,
// and emptied stacks and splits go. One that comes back while this client
// runs (an undo, a refused op, a runtime that lost it) returns to where it was. Splitting, reordering and resizing in a
// window are layout edits here, never document ops, and are not undoable.

import {
  dockPanels,
  dockStacks,
  findDockNode,
  findStack,
  insertTab,
  moveInDock,
  normalizeRatios,
  parentOf,
  placementOf,
  removeFromDock,
  sameDockTree,
  setSplitRatios,
  splitBeside,
  visitDock,
  stackOfPanel,
  type DockNode,
  type DockSpot,
  type PanelId,
  type SplitId,
  type StackId,
  type WindowId,
  type WorkspaceDocument,
} from '@workspace/document/contract'
import type { DocumentStore } from './store'

/** Where a panel goes in a window layout. */
export type LayoutSpot =
  | DockSpot
  /** A tab right after `panelId`, in its stack. */
  | { to: 'after'; panelId: PanelId }

/** Puts `panelId` at `spot`, moving it there when the layout has it. Null
 *  when the spot is not in the layout (or is gone once the panel left). */
export function placeInLayout(
  layout: DockNode | null,
  panelId: PanelId,
  spot: LayoutSpot,
  newId: () => string,
): DockNode | null {
  if (!layout) return null
  if (spot.to !== 'after') return moveInDock(layout, panelId, spot, { stack: newId, split: newId })
  const stack = stackOfPanel(layout, spot.panelId)
  return stack ? placeInLayout(layout, panelId, { to: 'stack', stackId: stack.id, after: spot.panelId }, newId) : null
}

/** Puts a panel that left the layout back where `was`, the layout it left,
 *  had it: exactly as it was when nothing else changed since, else in its
 *  stack after the tab it followed, else in a split beside its nearest
 *  neighbour that is still there. Null when none is. */
function returnToLayout(layout: DockNode | null, panelId: PanelId, was: DockNode, newId: () => string): DockNode | null {
  const present = new Set([...dockPanels(layout), panelId])
  let exact: DockNode | null = was
  for (const id of dockPanels(was)) if (!present.has(id) && exact) exact = removeFromDock(exact, id).dock
  if (exact && sameDockTree(removeFromDock(exact, panelId).dock, layout)) return exact

  const stack = stackOfPanel(was, panelId)
  if (!layout || !stack) return null
  const now = findStack(layout, stack.id)
  if (now) {
    const before = stack.panels.slice(0, stack.panels.indexOf(panelId))
    return insertTab(layout, stack.id, panelId, before.reverse().find((id) => now.panels.includes(id)) ?? null)
  }
  for (let at = parentOf(was, stack.id); at; at = parentOf(was, at.parent.id)) {
    const { parent, index } = at
    const nearest = [...parent.children.slice(0, index).reverse(), ...parent.children.slice(index + 1)]
    for (const neighbour of nearest) {
      // The neighbour, or what is left of it.
      let beside: string | null = null
      visitDock(neighbour, (node) => {
        if (!findDockNode(layout, node.id)) return false
        beside = node.id
        return true
      })
      if (!beside) continue
      const before = parent.children.indexOf(neighbour) > index
      const side = parent.direction === 'horizontal' ? (before ? 'left' : 'right') : (before ? 'top' : 'bottom')
      return splitBeside(layout, beside, side, { kind: 'stack', id: stack.id, panels: [panelId] }, newId())
    }
  }
  return null
}

interface ReconcileOptions {
  /** Where this client asked for panels to land, by panel. */
  spots?: ReadonlyMap<PanelId, LayoutSpot>
  /** The layout each panel that left was in, by panel: where one without a
   *  spot returns to. */
  left?: ReadonlyMap<PanelId, DockNode>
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
    const was = options.left?.get(panelId)
    const placed = (spot && placeInLayout(tree, panelId, spot, options.newId))
      || (was && returnToLayout(tree, panelId, was, options.newId))
    if (placed) tree = placed
    else if (!tree) tree = { kind: 'stack', id: options.newId(), panels: [panelId] }
    else {
      // The one before it is in the tree by now; the first leads the first stack.
      const before = panels[panels.indexOf(panelId) - 1] ?? null
      const stack = (before && stackOfPanel(tree, before)) || dockStacks(tree)[0]
      tree = insertTab(tree, stack.id, panelId, before)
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

interface WindowLayoutStoreOptions {
  document: DocumentStore
  /** The layouts this device remembered for the workspace. */
  saved?: WindowLayouts
  newId?: () => string
}

export function createWindowLayoutStore(options: WindowLayoutStoreOptions): WindowLayoutStore {
  const { document } = options
  const newId = options.newId ?? (() => globalThis.crypto.randomUUID())
  const saved = options.saved ?? {}
  const arranged = new Set<WindowId>()
  let layouts: Record<WindowId, DockNode | null> = {}
  /** Spots waiting for the op that brings their panel in, by panel. */
  let spots = new Map<PanelId, { windowId: WindowId; spot: LayoutSpot }>()
  /** The layout each panel that left a window was last in, by panel. */
  const left = new Map<PanelId, { windowId: WindowId; was: DockNode }>()
  const listeners = new Set<() => void>()

  const notify = () => {
    for (const listener of [...listeners]) {
      try { listener() } catch { /* isolate listeners */ }
    }
  }

  const reconcile = (windowId: WindowId, doc: WorkspaceDocument, base: DockNode | null): DockNode | null => {
    const panels = doc.windows[windowId]?.panels ?? []
    const layout = reconcileLayout(base, panels, {
      spots: new Map([...spots].filter(([, s]) => s.windowId === windowId).map(([id, s]) => [id, s.spot])),
      left: new Map([...left].filter(([, l]) => l.windowId === windowId).map(([id, l]) => [id, l.was])),
      newId,
    })
    if (base && layout !== base) {
      const now = new Set(panels)
      for (const id of dockPanels(base)) if (!now.has(id)) left.set(id, { windowId, was: base })
    }
    return layout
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
