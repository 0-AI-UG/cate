// Relations are lines context flows along (architecture 9.7): who gives it,
// who receives it, which way a drawn line runs, and the one walk that says
// what reaches a panel and where its own context goes. Pure.

import {
  endInsideArea,
  relationEndKey,
  relationProblem,
  type DocChange,
  type PanelId,
  type PanelRecord,
  type Relation,
  type RelationEnd,
  type WorkspaceDocument,
} from '@workspace/document/contract'

/** A panel type's part in relations, from its definition's `relation`. A type
 *  with a role gives context. */
export interface RelationRole {
  /** It receives context: agents run in it and get it with their prompts. */
  execution?: boolean
  /** The panel shows a file it shares with the agents it flows to. */
  sharesFile?(panel: PanelRecord): boolean
  /** What names its content in a reference (a path, a URL). */
  referenceDetail?(panel: PanelRecord): string | undefined
}

/** What a panel gives as context, beyond its reference. */
export interface FlowContent {
  /** What the text is, after the panel's name ("the end of its screen"). */
  shows: string
  text: string
  /** Which end matters when it is too long. */
  keep: 'start' | 'end'
  /** The command that reads all of it. */
  rest?: string
}

export type RelationRoleOf = (type: string) => RelationRole | undefined
export type IsPlaceholderType = (type: string) => boolean

/** Whether panels of the type can be related. */
export function takesPartInRelations(type: string, roleOf: RelationRoleOf): boolean {
  return roleOf(type) !== undefined
}

// --- The walk --------------------------------------------------------------------

export interface FlowEnd {
  /** A panel, a note or a skill. */
  end: Exclude<RelationEnd, { kind: 'area' }>
  /** Its own line ends at the start of the walk, not only through a port. */
  direct: boolean
}

export interface ContextFlow {
  ends: FlowEnd[]
  /** Every relation walked, in walk order. */
  relationIds: string[]
}

/** What flows into `start`, or out of it: the panels and items its lines
 *  lead to, against or along the flow, in relation order. An area port
 *  passes everything on; panels and items end the walk, so what reaches an
 *  agent is never handed on by it. */
export function contextFlow(start: RelationEnd, relations: Iterable<Relation>, direction: 'in' | 'out'): ContextFlow {
  const all = [...relations]
  const startKey = relationEndKey(start)
  const ends = new Map<string, FlowEnd>()
  const ports = new Set<string>([startKey])
  const relationIds: string[] = []
  const walk = (at: string) => {
    for (const relation of all) {
      const [near, far] = direction === 'in' ? [relation.to, relation.from] : [relation.from, relation.to]
      const key = relationEndKey(far)
      if (relationEndKey(near) !== at || key === startKey) continue
      relationIds.push(relation.id)
      if (far.kind !== 'area') {
        const known = ends.get(key)
        ends.set(key, { end: far, direct: at === startKey || !!known?.direct })
      } else if (!ports.has(key)) {
        ports.add(key)
        walk(key)
      }
    }
  }
  walk(startKey)
  return { ends: [...ends.values()], relationIds }
}

/** The panels of a flow that still exist, in walk order. */
export function flowPanels(flow: ContextFlow, panels: WorkspaceDocument['panels']): PanelRecord[] {
  return flow.ends.flatMap(({ end }) => (end.kind === 'panel' && panels[end.id] ? [panels[end.id]] : []))
}

/** What a canvas lights up for the selected panels: every line their context
 *  comes and goes by, and the panels at the far ends. */
export function relationHighlight(selectedIds: Iterable<PanelId>, relations: Iterable<Relation>): { panelIds: Set<PanelId>; relationIds: Set<string> } {
  const all = [...relations]
  const panelIds = new Set<PanelId>()
  const relationIds = new Set<string>()
  for (const id of selectedIds) {
    for (const direction of ['in', 'out'] as const) {
      const flow = contextFlow({ kind: 'panel', id }, all, direction)
      for (const { end } of flow.ends) if (end.kind === 'panel') panelIds.add(end.id)
      for (const relationId of flow.relationIds) relationIds.add(relationId)
    }
  }
  return { panelIds, relationIds }
}

// --- What can be related -------------------------------------------------------------

/** What is wrong with a line `from` → `to`, or null. Notes, skills, areas and panels
 *  with a role give context; areas and panels agents run in receive it.
 *  `isPlaceholder`: a panel still to become the type the person picks. */
export function newRelationProblem(
  doc: WorkspaceDocument,
  roleOf: RelationRoleOf,
  from: RelationEnd,
  to: RelationEnd,
  isPlaceholder?: IsPlaceholderType,
): string | null {
  const problem = relationProblem(doc, { from, to })
  if (problem) return problem.message
  if (from.kind === 'panel' && !takesPartInRelations(doc.panels[from.id].type, roleOf) && !isPlaceholder?.(doc.panels[from.id].type)) return 'this panel has no context to give'
  if (to.kind === 'panel') {
    const { type } = doc.panels[to.id]
    if (!roleOf(type)?.execution && !isPlaceholder?.(type)) return 'context flows into terminals and areas only'
  }
  return null
}

/** Which way context flows past an area's port from `other`: into the port
 *  from outside `in` and from inside `out`, else out of it. */
function flowsIntoPort(doc: WorkspaceDocument, port: Extract<RelationEnd, { kind: 'area' }>, other: RelationEnd): boolean {
  return (port.port === 'in') !== endInsideArea(doc, other, port.id)
}

/** The line a person means by connecting `a` to `b`: the way context flows
 *  past an area's port, else from `a` to `b`, and the other way round when
 *  only that way something receives. Null when neither does. */
export function relationBetween(
  doc: WorkspaceDocument,
  roleOf: RelationRoleOf,
  a: RelationEnd,
  b: RelationEnd,
  isPlaceholder?: IsPlaceholderType,
): Pick<Relation, 'from' | 'to'> | null {
  // Of two areas, the one around the other is the port context passes.
  const port = a.kind === 'area' && (b.kind !== 'area' || endInsideArea(doc, b, a.id)) ? a : b.kind === 'area' ? b : null
  const forward = !port ? true : port === a ? !flowsIntoPort(doc, port, b) : flowsIntoPort(doc, port, a)
  const ways = [{ from: a, to: b }, { from: b, to: a }]
  if (!forward) ways.reverse()
  return ways.find(({ from, to }) => newRelationProblem(doc, roleOf, from, to, isPlaceholder) === null) ?? null
}

/** The document's rule for every client's relations (`guardChanges`). */
export function relationChangeProblem(
  change: DocChange,
  doc: WorkspaceDocument,
  roleOf: RelationRoleOf,
  isPlaceholder: IsPlaceholderType,
): string | null {
  return change.kind === 'addRelation'
    ? newRelationProblem(doc, roleOf, change.relation.from, change.relation.to, isPlaceholder)
    : null
}

/** The changes that keep a placeholder's lines right once it became `record`:
 *  a line into a type that receives nothing is turned round, or removed when
 *  it could not run that way either. `doc` already holds `record`. */
export function relationsAfterReplace(doc: WorkspaceDocument, roleOf: RelationRoleOf, record: PanelRecord): DocChange[] {
  return Object.values(doc.relations).flatMap((relation): DocChange[] => {
    const { from, to, fromSide, toSide, ...rest } = relation
    const ours = (end: RelationEnd) => end.kind === 'panel' && end.id === record.id
    if ((!ours(from) && !ours(to)) || newRelationProblem(doc, roleOf, from, to) === null) return []
    const remove: DocChange = { kind: 'removeRelation', id: relation.id }
    if (newRelationProblem(doc, roleOf, to, from) !== null) return [remove]
    const turned: Relation = { ...rest, from: to, to: from, ...(toSide ? { fromSide: toSide } : {}), ...(fromSide ? { toSide: fromSide } : {}) }
    return [remove, { kind: 'addRelation', relation: turned }]
  })
}

/** A panel as prompts and clients name it: its title, type, id and what
 *  names its content. */
export function panelReference(panel: PanelRecord, roleOf: RelationRoleOf): string {
  const detail = roleOf(panel.type)?.referenceDetail?.(panel)
  const reference = `${JSON.stringify(panel.title)} (${panel.type}, panel ${panel.id}${detail ? `, ${JSON.stringify(detail)}` : ''})`
  // The same reference can be pasted as terminal input.
  // eslint-disable-next-line no-control-regex
  return reference.replace(/[\x00-\x1f\x7f-\x9f]/g, ' ')
}
