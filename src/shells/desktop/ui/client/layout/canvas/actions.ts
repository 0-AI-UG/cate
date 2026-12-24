// Creating panels on a canvas from the canvas UI (toolbar, context menu,
// shortcuts, relation drags). A new panel starts in the worktree of the bound
// area it lands in, else inherits the selected node's checkout; without an
// explicit spot it goes through the placement picker when that setting is on.

import { documentStoreFor } from '@client/document'
import type { Point, Size } from '@workspace/canvas/contract'
import { inheritedCheckout as checkoutOfPanel, dockLeaf, openLink } from '@client/host'
import type { CanvasId, NodeId, PanelId, PlaceTarget } from '@workspace/document/contract'
import { areaWorktreeAt, canvasPanelOf } from '@workspace/document/contract'
import { canvasHost, panelDefinition } from './ports'
import { canvasViewFor } from './registry'
import { canvasSetting } from './settings'
import { type CanvasViewStore } from './store'
import { focusedNodeId } from './selection'
import { clientStateFor } from '@client/document'

/** The checkout of the canvas's focused node's visible panel, for a new panel
 *  to inherit. */
export function inheritedCheckout(workspaceId: string, store: CanvasViewStore): { cwd?: string; worktreeId?: string } {
  const state = store.getState()
  const nodeId = focusedNodeId(state)
  if (!nodeId) return {}
  return checkoutOfPanel(workspaceId, dockLeaf(state.nodes[nodeId]?.dock, clientStateFor(workspaceId)?.getSnapshot().activeTabs))
}

export interface CanvasCreateOptions {
  /** Canvas point for the node's top-left; skips the picker. */
  position?: Point
  /** Land exactly at `position` instead of nudging it free. */
  exact?: boolean
  size?: Size
  /** Focus and centre the new node (default true). */
  focus?: boolean
  worktreeId?: string
  cwd?: string
  /** The type's own create options (url, filePath, ...). */
  [key: string]: unknown
}

/** Creates a panel of `type` on the canvas. Returns its id, or null when it
 *  was not created yet (the picker is open) or failed. A type that cannot
 *  live on a canvas goes next to the canvas panel instead. */
export function createPanelOnCanvas(workspaceId: string, canvasId: CanvasId, type: string, options: CanvasCreateOptions = {}): PanelId | null {
  const host = canvasHost()
  const store = canvasViewFor(workspaceId, canvasId)
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const definition = panelDefinition(type)
  const { position, exact, size, focus, ...rest } = options
  if (!store || !doc || !definition) return null
  const explicit = !!(rest.worktreeId || rest.cwd)
  const inherited = () => explicit ? {} : inheritedCheckout(workspaceId, store)

  if (!definition.canLiveOnCanvas) {
    const near = canvasPanelOf(doc, canvasId)?.id
    return host.createPanel(workspaceId, type, { ...inherited(), ...rest, ...(near ? { near } : {}) })
  }

  let created: PanelId | null = null
  placeOnCanvas(workspaceId, canvasId, type, (at) => {
    // The area's worktree, settled by createPanel, wins over the selection's.
    const inArea = areaWorktreeAt(documentStoreFor(workspaceId)?.getSnapshot() ?? doc, at) !== undefined
    created = host.createPanel(workspaceId, type, { ...(inArea ? {} : inherited()), ...rest, at })
    return created !== null
  }, { position, exact, size, focus })
  return created
}

/** Where `placeOnCanvas` puts a new node. */
export interface CanvasPlaceOptions {
  position?: Point
  exact?: boolean
  size?: Size
  /** Focus and centre the new node (default true). */
  focus?: boolean
}

/** Picks a spot for a new panel of `type` the way `createPanelOnCanvas` does
 *  (as `planPlacement` plans it: the picker unless one spot is asked for or
 *  the canvas is empty, else straight to the planned spot)
 *  and hands it to `make`, which creates the panel there and answers whether
 *  it did. `make` may run later, once the person picked. */
export function placeOnCanvas(
  workspaceId: string,
  canvasId: CanvasId,
  type: string,
  make: (at: Extract<PlaceTarget, { to: 'canvas' }>) => boolean,
  options: CanvasPlaceOptions = {},
): void {
  const store = canvasViewFor(workspaceId, canvasId)
  if (!store) return
  const size = options.size ?? panelDefinition(type)?.defaultSize
  if (!size) return
  const place = (point: Point | undefined, nodeSize: Size, exactPoint: boolean): NodeId | null => {
    const at = store.getState().placeTarget(nodeSize, point ? { position: point, exact: exactPoint } : {})
    if (!make(at)) return null
    if (options.focus !== false) store.getState().focusAndCenter(at.nodeId)
    return at.nodeId
  }

  if (options.position) {
    place(options.position, size, !!options.exact)
    return
  }
  const began = store.getState().beginPlacement({
    subject: { kind: 'panel', type },
    availability: 'new',
    existing: [],
    size,
    spots: canvasSetting('placementSpots'),
    // The planned spots are already free and grid aligned.
    place: (point, nodeSize) => place(point, nodeSize, true),
    onCancelled: () => {},
  })
  if (!began) place(undefined, size, false)
}

/** Opens a file on the canvas: the panel already showing it, else a new one. */
export function openFileOnCanvas(workspaceId: string, canvasId: CanvasId, path: string): void {
  void openLink(workspaceId, { kind: 'file', path }, { place: (type, options) => createPanelOnCanvas(workspaceId, canvasId, type, options) })
}
