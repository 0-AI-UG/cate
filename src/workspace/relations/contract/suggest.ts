// What Cate suggests with a new thing on a canvas: what to connect it to, and
// an area around it and what it works with. Only ever suggested: a line sends
// context to an agent, which is a person's decision. What can be connected is
// `relationBetween`'s rule; how much sense it makes is learned from the example
// canvases in `scripts/placement-model`. Pure.

import { areaOfRect, rectCenter, rectsOverlap, type Rect } from '@workspace/canvas/contract'
import { canvasItems, dockPanels, newAreaRect, relationEndKey, type CanvasModel, type PanelType, type PlacementOrigin, type RelationEnd, type WorkspaceDocument } from '@workspace/document/contract'
import type { RelationRoleOf } from './flow'
import { AREA_WEIGHTS, LINK_WEIGHTS } from './suggestWeights'

/** What is being placed: an item, or a panel of a type. */
export type NewThing = { kind: 'note' | 'skill' } | { kind: 'panel'; type: PanelType }

interface There { end: Exclude<RelationEnd, { kind: 'area' }>; rect: Rect; type?: PanelType }

/** What a canvas holds that can be connected. */
function whatIsThere(doc: WorkspaceDocument, canvas: CanvasModel): There[] {
  return [
    ...Object.values(canvas.nodes).flatMap((node) => dockPanels(node.dock).map((id): There => ({ end: { kind: 'panel', id }, rect: node.rect, type: doc.panels[id].type }))),
    ...canvasItems(canvas).flatMap(({ kind, item }): There[] => kind === 'area' ? [] : [{ end: { kind, id: item.id }, rect: item.rect }]),
  ]
}

const chance = (features: readonly number[], weights: readonly number[]): number =>
  1 / (1 + Math.exp(-features.reduce((sum, value, i) => sum + value * weights[i], weights[features.length])))

const sameSort = (thing: NewThing, other: There) => thing.kind === 'panel' ? other.type === thing.type : other.end.kind === thing.kind

/** Everything a new thing could be connected to, with the features that say how
 *  much sense that makes. */
export function linkChoices(doc: WorkspaceDocument, canvas: CanvasModel, roleOf: RelationRoleOf, thing: NewThing, spot: Rect, origins: readonly PlacementOrigin[]): Array<{ end: There['end']; features: number[] }> {
  const all = whatIsThere(doc, canvas)
  const receives = (type?: PanelType) => !!type && !!roleOf(type)?.execution
  const gives = (type?: PanelType) => !type || !!roleOf(type)
  const ownType = thing.kind === 'panel' ? thing.type : undefined
  const originKeys = new Set(origins.map((o) => `${o.kind}:${o.id}`))
  const lines = new Map<string, Set<string>>()
  for (const { from, to } of Object.values(doc.relations)) {
    for (const [a, b] of [[from, to], [to, from]]) {
      const key = relationEndKey(a)
      lines.set(key, (lines.get(key) ?? new Set()).add(relationEndKey(b)))
    }
  }
  const linked = (a: There, b: There) => lines.get(relationEndKey(a.end))?.has(relationEndKey(b.end)) ?? false
  const agents = new Set(all.filter((other) => receives(other.type)).map((other) => relationEndKey(other.end)))
  const areas = Object.values(canvas.areas)
  const home = areaOfRect(areas, spot)
  // How the person does it: of the things of this sort, how many are connected.
  const sort = all.filter((other) => sameSort(thing, other))
  const habit = sort.length ? sort.filter((other) => [...lines.get(relationEndKey(other.end)) ?? []].some((key) => agents.has(key))).length / sort.length : 0.5
  return all.flatMap((other) => {
    if (!((receives(other.type) && gives(ownType)) || (receives(ownType) && gives(other.type)))) return []
    const isOrigin = originKeys.has(relationEndKey(other.end))
    const viaOrigin = !isOrigin && all.some((o) => originKeys.has(relationEndKey(o.end)) && sameSort(thing, o) && linked(o, other))
    const at = rectCenter(other.rect)
    const mine = rectCenter(spot)
    return [{
      end: other.end,
      features: [
        isOrigin, viaOrigin,
        thing.kind !== 'panel', receives(ownType) && receives(other.type),
        // What counts only for what it belongs to.
        (isOrigin || viaOrigin) && !receives(ownType), (isOrigin || viaOrigin) && habit > 0.5, (isOrigin || viaOrigin) && habit < 0.5,
        areaOfRect(areas, other.rect) === home, Math.min(4, Math.hypot(at.x - mine.x, at.y - mine.y) / 1000),
      ].map(Number),
    }]
  })
}

/** What to connect a new thing at `spot` to, best first. */
export function suggestLinks(...args: Parameters<typeof linkChoices>): RelationEnd[] {
  return linkChoices(...args).map(({ end, features }) => ({ end, chance: chance(features, LINK_WEIGHTS) }))
    .filter((choice) => choice.chance > 0.5).sort((a, b) => b.chance - a.chance).map((choice) => choice.end)
}

/** The group a new thing at `spot` joins through `links`, as an area would hold
 *  it, with the features that say whether one should; null where none can: it
 *  is in an area already, or something foreign is in the way. */
export function areaChoice(doc: WorkspaceDocument, canvas: CanvasModel, roleOf: RelationRoleOf, spot: Rect, links: readonly RelationEnd[]): { rect: Rect; features: number[] } | null {
  const areas = Object.values(canvas.areas)
  if (areaOfRect(areas, spot)) return null
  const all = whatIsThere(doc, canvas)
  const relations = Object.values(doc.relations).map(({ from, to }) => [relationEndKey(from), relationEndKey(to)])
  const keys = new Set(links.map(relationEndKey))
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

/** The area to put around a new thing and what it works with, if one makes
 *  sense. */
export function suggestArea(...args: Parameters<typeof areaChoice>): Rect | null {
  const choice = areaChoice(...args)
  return choice && chance(choice.features, AREA_WEIGHTS) > 0.5 ? choice.rect : null
}
