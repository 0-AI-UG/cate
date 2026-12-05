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

export function connectedPanelIds(panelId: PanelId, relations: Iterable<PanelRelation>): PanelId[] {
  const ids = new Set<PanelId>()
  for (const { fromPanelId, toPanelId } of relations) {
    if (fromPanelId === panelId) ids.add(toPanelId)
    if (toPanelId === panelId) ids.add(fromPanelId)
  }
  return [...ids]
}

/** The connection is symmetric. The endpoint order only describes its geometry. */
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
