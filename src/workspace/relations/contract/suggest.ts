// What Cate suggests with a new thing on a canvas: an area around it, what it
// is for and what that is connected to. Connections are never suggested: a line
// sends context to an agent, which is a person's decision. When an area makes
// sense is learned from the example canvases in `scripts/placement-model`. Pure.

import { areaOfRect, rectsOverlap, type Rect } from '@workspace/canvas/contract'
import { canvasItems, dockPanels, newAreaRect, relationEndKey, type CanvasModel, type PanelType, type PlacementOrigin, type RelationEnd, type WorkspaceDocument } from '@workspace/document/contract'
import type { RelationRoleOf } from './flow'
import { AREA_WEIGHTS } from './suggestWeights'

interface There { end: Exclude<RelationEnd, { kind: 'area' }>; rect: Rect; type?: PanelType }

/** What a canvas holds besides areas. */
function whatIsThere(doc: WorkspaceDocument, canvas: CanvasModel): There[] {
  return [
    ...Object.values(canvas.nodes).flatMap((node) => dockPanels(node.dock).map((id): There => ({ end: { kind: 'panel', id }, rect: node.rect, type: doc.panels[id].type }))),
    ...canvasItems(canvas).flatMap(({ kind, item }): There[] => kind === 'area' ? [] : [{ end: { kind, id: item.id }, rect: item.rect }]),
  ]
}

const chance = (features: readonly number[], weights: readonly number[]): number =>
  1 / (1 + Math.exp(-features.reduce((sum, value, i) => sum + value * weights[i], weights[features.length])))

/** The group a new thing at `spot` joins: `origins`, what it is for, and all
 *  they are connected to, as an area would hold it, with the features that say whether one should; null where none can: it
 *  is in an area already, or something foreign is in the way. */
export function areaChoice(doc: WorkspaceDocument, canvas: CanvasModel, roleOf: RelationRoleOf, spot: Rect, origins: readonly PlacementOrigin[]): { rect: Rect; features: number[] } | null {
  const areas = Object.values(canvas.areas)
  if (areaOfRect(areas, spot)) return null
  const all = whatIsThere(doc, canvas)
  const relations = Object.values(doc.relations).map(({ from, to }) => [relationEndKey(from), relationEndKey(to)])
  const keys = new Set(origins.map(({ kind, id }) => `${kind}:${id}`))
  for (let grew = true; grew;) {
    grew = false
    for (const [a, b] of relations) {
      if (keys.has(a) !== keys.has(b)) { keys.add(a).add(b); grew = true }
    }
  }
  const group = all.filter(({ end }) => keys.has(relationEndKey(end)))
  if (group.length === 0 || group.some(({ rect }) => areaOfRect(areas, rect))) return null
  const rect = newAreaRect(spot.origin, [spot, ...group.map((g) => g.rect)])
  const foreign = [...all.filter((other) => !group.some((g) => g.rect === other.rect)).map((other) => other.rect), ...areas.map((area) => area.rect)]
  if (foreign.some((other) => rectsOverlap(other, rect))) return null
  const inAreas = all.filter((other) => areaOfRect(areas, other.rect)).length
  const agents = new Set(group.filter((g) => g.type && roleOf(g.type)?.execution).map((g) => g.rect)).size
  return {
    rect,
    features: [
      group.length + 1 >= 3, group.length + 1 >= 4,
      areas.length > 0, all.length ? inAreas / all.length : 0,
      foreign.length > 0, agents > 2,
    ].map(Number),
  }
}

/** The area to put around a new thing and what it is for, if one makes sense. */
export function suggestArea(...args: Parameters<typeof areaChoice>): Rect | null {
  const choice = areaChoice(...args)
  return choice && chance(choice.features, AREA_WEIGHTS) > 0.5 ? choice.rect : null
}
