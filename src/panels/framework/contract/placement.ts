// Where a new panel goes when its options name no explicit target. One rule
// for the runtime's panel factory and client-side creation. Pure.

import { newNodeRect } from '@workspace/canvas/contract'
import {
  MAIN_WINDOW,
  areaWorktreeAt,
  canvasPanelOf,
  canvasSpace,
  placementOf,
  type PlaceTarget,
  type WorkspaceDocument,
} from '@workspace/document/contract'
import type { AnyPanelDefinition, PanelPlacementOptions } from './definition'

/** A new panel's options with its target settled (`placeTargetFor`) and,
 *  when it names no checkout of its own and lands in an area bound to a
 *  worktree, that worktree (architecture 9.3). */
export function settleNewPanel<O extends PanelPlacementOptions & { worktreeId?: string; cwd?: unknown }>(
  doc: WorkspaceDocument,
  definition: AnyPanelDefinition,
  options: O,
  makeId: () => string,
): O & { at: PlaceTarget; worktreeId?: string } {
  const at = placeTargetFor(doc, definition, options, makeId)
  const worktreeId = options.worktreeId === undefined && options.cwd === undefined ? areaWorktreeAt(doc, at) : undefined
  return { ...options, at, ...(worktreeId ? { worktreeId } : {}) }
}

/** Next to `near`, else the main window: at the spot recommended first on its
 *  canvas (or the canvas it shows), or right after it in its window. One rule
 *  for a panel a person opens and one an agent does. */
export function placeTargetFor(
  doc: WorkspaceDocument,
  definition: AnyPanelDefinition,
  placement: PanelPlacementOptions,
  makeId: () => string,
): PlaceTarget {
  if (placement.at) return placement.at
  const nearId = placement.near
  const nearRecord = nearId ? doc.panels[nearId] : undefined
  const onCanvas = (canvasId: string, beside: string | null): PlaceTarget | null => {
    const canvas = doc.canvases[canvasId]
    if (!canvas || !definition.canLiveOnCanvas) return null
    const size = placement.size ?? definition.defaultSize
    const rect = newNodeRect(canvasSpace(canvas), size, { besideId: beside, position: placement.position, exact: placement.exact })
    return { to: 'canvas', canvasId: canvas.id, nodeId: makeId(), stackId: makeId(), rect }
  }
  // A canvas panel as `near` means "on that canvas".
  if (nearRecord?.canvasId) {
    const target = onCanvas(nearRecord.canvasId, null)
    if (target) return target
  }
  const near = nearId ? placementOf(doc, nearId) : null
  if (near?.kind === 'node') {
    const target = onCanvas(near.dock.canvasId, near.dock.nodeId)
    if (target) return target
    // A panel that cannot sit on a canvas goes into the canvas panel's window.
    const host = canvasPanelOf(doc, near.dock.canvasId)
    const hostPlacement = host ? placementOf(doc, host.id) : null
    if (hostPlacement?.kind === 'window') return { to: 'window', windowId: hostPlacement.windowId, after: host!.id }
  }
  if (near?.kind === 'window') return { to: 'window', windowId: near.windowId, after: nearId }
  return { to: 'window', windowId: MAIN_WINDOW }
}
