// Where the app puts something new (`MobilePlacement`): in the dock when it
// names none, else on a canvas panel's canvas, at a spot the person picked,
// centred near a point or where there is room. Spots are the ones every
// client offers (`client/host`'s nodeSpot); the app only draws them.

import { areaAround, createAreaAt, freeSpot, makeRoom, newId, panelDefinition, planSpots, spotContext, subjectSize } from '@client/host'
import { documentStoreFor } from '@client/document'
import type { PanelPlacementOptions } from '@panels/framework/contract'
import { originCentredOn, type PlacementCandidate, type Point, type Rect } from '@workspace/canvas/contract'
import type { PlacementOrigin, PlaceTarget, PlacementSubject, WorkspaceDocument } from '@workspace/document/contract'
import type { MobileCanvasRect, MobilePlacement, MobilePlacementPlan, MobileSpot } from '../contract'

const toRect = ({ x, y, width, height }: MobileCanvasRect): Rect => ({ origin: { x, y }, size: { width, height } })
const fromRect = ({ origin, size }: Rect): MobileCanvasRect => ({ x: origin.x, y: origin.y, width: size.width, height: size.height })

/** The create options of a new panel of `type` placed without a picked spot. */
export function placementOptions(type: string, placement: MobilePlacement | null | undefined): PanelPlacementOptions {
  if (!placement) return {}
  const near = placement.canvasPanelId
  const { point } = placement
  const size = panelDefinition(type)?.defaultSize
  return point && size ? { near, position: originCentredOn(point, size) } : { near }
}

const canvasIdOf = (doc: WorkspaceDocument, canvasPanelId: string): string | undefined => {
  const canvasId = doc.panels[canvasPanelId]?.canvasId
  return canvasId && doc.canvases[canvasId] ? canvasId : undefined
}

/** What is new belongs to the panel that opens it, else to nothing: the phone
 *  has no selection. */
const originsOf = (sourcePanelId: string | undefined): PlacementOrigin[] => sourcePanelId ? [{ kind: 'panel', id: sourcePanelId }] : []

function spot(doc: WorkspaceDocument, canvasId: string, subject: PlacementSubject, { point, size, grows }: PlacementCandidate, sourcePanelId: string | undefined): MobileSpot {
  // Only what the person adds gets an area suggested, not what a panel opens.
  const area = sourcePanelId ? null : areaAround(doc, canvasId, subject, { point, size }, [])
  return { rect: fromRect({ origin: point, size }), ...(grows ? { grows } : {}), ...(area ? { area: fromRect(area) } : {}) }
}

/** How a new `subject` gets its spot on the canvas `canvasPanelId` shows, for
 *  the part of it on screen; null without that canvas. */
export function planPlacementOn(
  doc: WorkspaceDocument,
  canvasPanelId: string,
  subject: PlacementSubject,
  visible: MobileCanvasRect,
  sourcePanelId?: string,
): MobilePlacementPlan | null {
  const canvasId = canvasIdOf(doc, canvasPanelId)
  const context = canvasId ? spotContext(doc, canvasId, subject, originsOf(sourcePanelId)) : null
  if (!canvasId || !context) return null
  // The visible rect as a viewport at zoom 1.
  const viewport = { offset: { x: -visible.x, y: -visible.y }, zoom: 1, containerSize: { width: visible.width, height: visible.height } }
  const plan = planSpots(context, subject, subjectSize(subject), viewport)
  return plan.kind === 'place'
    ? { place: spot(doc, canvasId, subject, plan, sourcePanelId) }
    : { pick: plan.candidates.map((candidate) => spot(doc, canvasId, subject, candidate, sourcePanelId)) }
}

/** The spot at `point`, when the person points anywhere instead. */
export function freeSpotOn(doc: WorkspaceDocument, canvasPanelId: string, subject: PlacementSubject, point: Point, sourcePanelId?: string): MobileSpot | null {
  const canvasId = canvasIdOf(doc, canvasPanelId)
  const context = canvasId ? spotContext(doc, canvasId, subject, originsOf(sourcePanelId)) : null
  if (!canvasId || !context) return null
  const size = subjectSize(subject)
  return spot(doc, canvasId, subject, { point: freeSpot(context.space, subject, size, point), size }, sourcePanelId)
}

/** Creates something at the spot `placement` picked: makes its room, hands
 *  `make` the spot, and puts the area around it when the person took it.
 *  Null without a picked spot's canvas, or when `make` answers null. */
export function atSpot<T>(
  workspaceId: string,
  { canvasPanelId, spot, takeArea }: MobilePlacement & { spot: MobileSpot },
  make: (at: Extract<PlaceTarget, { to: 'canvas' }>) => T | null,
): T | null {
  const doc = documentStoreFor(workspaceId)?.getSnapshot()
  const canvasId = doc ? canvasIdOf(doc, canvasPanelId) : undefined
  if (!canvasId) return null
  const shrink = makeRoom(workspaceId, canvasId, spot.grows)
  const made = make({ to: 'canvas', canvasId, nodeId: newId(), stackId: newId(), rect: toRect(spot.rect) })
  if (made === null) shrink()
  else if (takeArea && spot.area) createAreaAt(workspaceId, canvasId, toRect(spot.area))
  return made
}
