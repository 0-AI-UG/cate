// Where a new panel goes when its options name no explicit target. One rule
// for the runtime's panel factory and client-side creation. Pure.

import { bestSpot, newNodeRect, type Rect } from '@workspace/canvas/contract'
import {
  MAIN_WINDOW,
  applyOp,
  areaWorktreeAt,
  canvasPanelOf,
  growthChanges,
  placementContext,
  placementOf,
  placementSpace,
  type DocChange,
  type PanelId,
  type PlaceTarget,
  type WorkspaceDocument,
} from '@workspace/document/contract'
import type { AnyPanelDefinition, PanelPlacementOptions } from './definition'

/** A new panel's options with its target settled (`placeTargetFor`) and,
 *  when it names no checkout of its own and lands in an area bound to a
 *  worktree, that worktree. */
export function settleNewPanel<O extends PanelPlacementOptions & { worktreeId?: string; cwd?: unknown }>(
  doc: WorkspaceDocument,
  definition: AnyPanelDefinition,
  options: O,
  makeId: () => string,
): O & { at: PlaceTarget; room: DocChange[]; worktreeId?: string } {
  const { at, room } = placeNewPanel(doc, definition, options, makeId)
  // The area it lands in is the one that made room for it.
  const roomy = room.length > 0 ? applyOp(doc, { kind: 'batch', changes: room }).doc : doc
  const worktreeId = options.worktreeId === undefined && options.cwd === undefined ? areaWorktreeAt(roomy, at) : undefined
  return { ...options, at, room, ...(worktreeId ? { worktreeId } : {}) }
}

/** Where a new panel goes (`placeNewPanel`), without the room it needs. */
export const placeTargetFor = (...args: Parameters<typeof placeNewPanel>): PlaceTarget => placeNewPanel(...args).at

/** Next to `near`, else the main window: at the spot recommended first for what
 *  belongs to `near` on its canvas (or on the canvas it shows), or right after
 *  it in its window. One rule for a panel a person opens and one an agent does.
 *  `room` are the changes that make a full area hold it. */
export function placeNewPanel(
  doc: WorkspaceDocument,
  definition: AnyPanelDefinition,
  placement: PanelPlacementOptions,
  makeId: () => string,
): { at: PlaceTarget; room: DocChange[] } {
  if (placement.at) return { at: placement.at, room: placement.room ?? [] }
  const nearId = placement.near
  const nearRecord = nearId ? doc.panels[nearId] : undefined
  const onCanvas = (canvasId: string, beside: PanelId | null): { at: PlaceTarget; room: DocChange[] } | null => {
    const canvas = doc.canvases[canvasId]
    if (!canvas || !definition.canLiveOnCanvas) return null
    const size = placement.size ?? definition.defaultSize
    const target = (rect: Rect): PlaceTarget => ({ to: 'canvas', canvasId: canvas.id, nodeId: makeId(), stackId: makeId(), rect })
    if (!beside || placement.position) return { at: target(newNodeRect(placementSpace(doc, canvas), size, { position: placement.position, exact: placement.exact })), room: [] }
    const { space, hints } = placementContext(doc, canvas, { kind: 'panel', type: definition.type }, [{ kind: 'panel', id: beside }])
    const spot = bestSpot(space, size, hints)
    return { at: target({ origin: spot.point, size: spot.size }), room: growthChanges(canvas, spot.grows) }
  }
  // A canvas panel as `near` means "on that canvas".
  if (nearRecord?.canvasId) {
    const target = onCanvas(nearRecord.canvasId, null)
    if (target) return target
  }
  const near = nearId ? placementOf(doc, nearId) : null
  if (near?.kind === 'node') {
    const target = onCanvas(near.dock.canvasId, nearId!)
    if (target) return target
    // A panel that cannot sit on a canvas goes into the canvas panel's window.
    const host = canvasPanelOf(doc, near.dock.canvasId)
    const hostPlacement = host ? placementOf(doc, host.id) : null
    if (hostPlacement?.kind === 'window') return { at: { to: 'window', windowId: hostPlacement.windowId, after: host!.id }, room: [] }
  }
  if (near?.kind === 'window') return { at: { to: 'window', windowId: near.windowId, after: nearId }, room: [] }
  return { at: { to: 'window', windowId: MAIN_WINDOW }, room: [] }
}
