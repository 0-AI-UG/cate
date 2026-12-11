import type { DocChange, PanelId, PanelRecord, PanelRelation, WorkspaceDocument } from '@workspace/document/contract'

export interface RelationRole {
  execution?: boolean
  sharesFile?(panel: PanelRecord): boolean
  referenceDetail?(panel: PanelRecord): string | undefined
}

export type RelationRoleOf = (type: string) => RelationRole | undefined
export type IsPlaceholderType = (type: string) => boolean

export function takesPartInRelations(type: string, roleOf: RelationRoleOf): boolean {
  return roleOf(type) !== undefined
}

/** The panels `panelId`'s relations point to, in relation order. A relation
 *  goes from its `fromPanelId` (the source) to its `toPanelId`. */
export function relationTargetIds(panelId: PanelId, relations: Iterable<PanelRelation>): PanelId[] {
  const ids = new Set<PanelId>()
  for (const { fromPanelId, toPanelId } of relations) if (fromPanelId === panelId) ids.add(toPanelId)
  return [...ids]
}

/** A panel reached from an execution panel, by the relation `relationId`,
 *  with the panels it leads on to. `repeat`: it was reached before, so it is
 *  listed again without what it leads to. */
export interface RelationGraphNode {
  panel: PanelRecord
  relationId: string
  repeat: boolean
  next: RelationGraphNode[]
}

/** What an execution panel's relations reach, following each relation's
 *  direction: depth first, in relation order. The walk passes through every
 *  panel and stops at an execution panel: that panel is included, the
 *  relations leaving it are its own. A relation back to the source is left
 *  out; a panel reached twice is a `repeat`. Empty when the source is not an
 *  execution panel, unless `fromAnyPanel` (what lies downstream of any panel,
 *  by the same rule). */
export function relationGraph(
  sourceId: PanelId,
  relations: Iterable<PanelRelation>,
  panelOf: (id: PanelId) => PanelRecord | undefined,
  roleOf: RelationRoleOf,
  options: { fromAnyPanel?: boolean } = {},
): RelationGraphNode[] {
  const source = panelOf(sourceId)
  if (!source || !(options.fromAnyPanel || roleOf(source.type)?.execution)) return []
  const all = [...relations]
  const seen = new Set<PanelId>([sourceId])
  const walk = (fromId: PanelId): RelationGraphNode[] => {
    const targets = new Set<PanelId>()
    return all.flatMap(({ id: relationId, fromPanelId, toPanelId: id }): RelationGraphNode[] => {
      if (fromPanelId !== fromId || targets.has(id)) return []
      targets.add(id)
      const panel = panelOf(id)
      if (!panel || id === sourceId) return []
      if (seen.has(id)) return [{ panel, relationId, repeat: true, next: [] }]
      seen.add(id)
      const next = roleOf(panel.type)?.execution ? [] : walk(id)
      return [{ panel, relationId, repeat: false, next }]
    })
  }
  return walk(sourceId)
}

/** Every panel of a relation graph once, in walk order. */
export function relationGraphPanels(graph: readonly RelationGraphNode[]): PanelRecord[] {
  const out: PanelRecord[] = []
  const visit = (nodes: readonly RelationGraphNode[]) => {
    for (const node of nodes) {
      if (node.repeat) continue
      out.push(node.panel)
      visit(node.next)
    }
  }
  visit(graph)
  return out
}

/** The relations a graph walked, the ones reaching a repeat included, in
 *  walk order. */
export function relationGraphRelationIds(graph: readonly RelationGraphNode[]): string[] {
  const out: string[] = []
  const visit = (nodes: readonly RelationGraphNode[]) => {
    for (const node of nodes) {
      out.push(node.relationId)
      visit(node.next)
    }
  }
  visit(graph)
  return out
}

/** What a canvas lights up for the selected panels: the relations and
 *  panels of each one's graph, walked from any panel (`fromAnyPanel`). */
export function relationHighlight(
  selectedIds: Iterable<PanelId>,
  relations: Iterable<PanelRelation>,
  panelOf: (id: PanelId) => PanelRecord | undefined,
  roleOf: RelationRoleOf,
): { panelIds: Set<PanelId>; relationIds: Set<string> } {
  const all = [...relations]
  const panelIds = new Set<PanelId>()
  const relationIds = new Set<string>()
  for (const id of selectedIds) {
    const graph = relationGraph(id, all, panelOf, roleOf, { fromAnyPanel: true })
    for (const panel of relationGraphPanels(graph)) panelIds.add(panel.id)
    for (const relationId of relationGraphRelationIds(graph)) relationIds.add(relationId)
  }
  return { panelIds, relationIds }
}

export function newRelationProblem(
  doc: Pick<WorkspaceDocument, 'panels'>,
  roleOf: RelationRoleOf,
  fromPanelId: string,
  toPanelId: string,
  isPlaceholder?: IsPlaceholderType,
): string | null {
  const from = doc.panels[fromPanelId]
  const to = doc.panels[toPanelId]
  if (!from || !to) return 'a panel of the relation is gone'
  if (fromPanelId === toPanelId) return 'a panel cannot relate to itself'
  if (!takesPartInRelations(from.type, roleOf) || !(takesPartInRelations(to.type, roleOf) || isPlaceholder?.(to.type))) {
    return 'only panels that take part in relations can be related'
  }
  return null
}

export function relationChangeProblem(
  change: DocChange,
  doc: WorkspaceDocument,
  roleOf: RelationRoleOf,
  isPlaceholder: IsPlaceholderType,
): string | null {
  return change.kind === 'addRelation'
    ? newRelationProblem(doc, roleOf, change.relation.fromPanelId, change.relation.toPanelId, isPlaceholder)
    : null
}

export function panelReference(panel: PanelRecord, roleOf: RelationRoleOf): string {
  const detail = roleOf(panel.type)?.referenceDetail?.(panel)
  const reference = `${JSON.stringify(panel.title)} (${panel.type}, panel ${panel.id}${detail ? `, ${JSON.stringify(detail)}` : ''})`
  // The same reference can be pasted as terminal input.
  // eslint-disable-next-line no-control-regex
  return reference.replace(/[\x00-\x1f\x7f-\x9f]/g, ' ')
}
