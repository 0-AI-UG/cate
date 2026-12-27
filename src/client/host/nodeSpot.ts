// The placement a person picks on a canvas, the same on every client: what
// the new thing belongs to, the recommended spots, the area suggested around
// one, a spot pointed at freely, and the room a spot makes in a full area.
// Shells only show the spots and say which one was taken.

import {
  nudgeToFree,
  originCentredOn,
  planPlacement,
  snapToGrid,
  type Box,
  type CanvasSpace,
  type PlacementCandidate,
  type PlacementPlan,
  type Point,
  type Rect,
  type RegionGrowth,
  type Size,
  type Viewport,
} from '@workspace/canvas/contract'
import {
  growthChanges,
  isRegionKind,
  ITEM_SIZE,
  placementContext,
  type CanvasId,
  type NodeId,
  type PlacementContext,
  type PlacementOrigin,
  type PlacementSubject,
  type WorkspaceDocument,
} from '@workspace/document/contract'
import { suggestArea } from '@workspace/relations/contract'
import { documentStoreFor } from '@client/document'
import { panelDefaultSize, panelDefinition } from './definitions'

/** The size something new has until the person or its area says otherwise. */
export const subjectSize = (subject: PlacementSubject): Size =>
  subject.kind === 'panel' ? panelDefaultSize(subject.type) : ITEM_SIZE[subject.kind]

/** The spots for a `subject` with `context` (`placementContext`): straight
 *  there, or a choice. */
export function planSpots(
  context: PlacementContext,
  subject: PlacementSubject,
  size: Size,
  viewport: Viewport,
  { focusedNodeId = null, anchor = null }: { focusedNodeId?: NodeId | null; anchor?: Point | null } = {},
): PlacementPlan {
  return planPlacement(context.space, size, viewport, { focusedNodeId, anchor, fixedSize: subject.kind !== 'panel', ...context.hints })
}

/** The context of a `subject` that belongs to `origins` on a canvas. */
export function spotContext(
  doc: WorkspaceDocument,
  canvasId: CanvasId,
  subject: PlacementSubject,
  origins: readonly PlacementOrigin[],
  nodes?: Readonly<Record<string, Box>>,
): PlacementContext | null {
  const canvas = doc.canvases[canvasId]
  return canvas ? placementContext(doc, canvas, subject, origins, nodes) : null
}

/** The area Cate would put around a new `subject` at `spot`, or null. */
export function areaAround(
  doc: WorkspaceDocument,
  canvasId: CanvasId,
  subject: PlacementSubject,
  spot: PlacementCandidate,
  origins: readonly PlacementOrigin[],
): Rect | null {
  const canvas = doc.canvases[canvasId]
  if (!canvas || subject.kind === 'area') return null
  return suggestArea(doc, canvas, (type) => panelDefinition(type)?.relation, { origin: spot.point, size: spot.size }, origins)
}

/** Where `size` goes when the person points at `point` instead of taking a
 *  recommended spot. */
export function freeSpot(space: CanvasSpace, subject: PlacementSubject, size: Size, point: Point): Point {
  const desired = originCentredOn(point, size)
  return subject.kind !== 'panel' && isRegionKind(subject.kind) ? snapToGrid(desired) : nudgeToFree(space, size, desired)
}

/** Makes the room a spot needs in its area; returns how to take it back. */
export function makeRoom(workspaceId: string, canvasId: CanvasId, growth: RegionGrowth | undefined): () => void {
  const document = documentStoreFor(workspaceId)
  const canvas = document?.getSnapshot().canvases[canvasId]
  const changes = canvas ? growthChanges(canvas, growth) : []
  if (!document || !canvas || changes.length === 0) return () => {}
  const undo = changes.flatMap((change) => change.kind === 'updateArea' ? [{ ...change, patch: { rect: canvas.areas[change.id].rect } }] : [])
  document.propose({ kind: 'batch', changes })
  return () => { document.propose({ kind: 'batch', changes: undo }) }
}
