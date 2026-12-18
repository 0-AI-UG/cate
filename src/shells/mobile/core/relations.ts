// Relations for the app (architecture 9.7): each workspace's relations as
// the app shows them, whether relations are on there (the workspace setting,
// mirrored per connection), and the core API that edits them with the shared
// edits (workspace/relations client) on the document mirror.

import { documentStoreFor } from '@client/document'
import { panelDefinition } from '@client/host'
import { canvasNodeOf, findNote, findSkill, itemsOf, pairedRelations, panelEnd, relationCurve, type PanelRecord, type Relation, type RelationEnd, type WorkspaceDocument } from '@workspace/document/contract'
import { CONTEXT_MODE_LABELS, contextFlow, flowPanels, relationContextMode, type FlowEnd, type RelationContextMode, type RelationRole } from '@workspace/relations/contract'
import { connect, disconnectSource, removeRelation, setRelationContextMode } from '@workspace/relations/client'
import type { MobileConnected, MobileContextMode, MobileCoreMethods, MobilePanel, MobileRelation, MobileRelationCurve } from '../contract'
import type { WorkspaceSettingsMirrors } from '@kernel/settings/client'
import type { WorkspaceSettings } from '@panels/settings'

type Handlers<M extends keyof MobileCoreMethods> = {
  [K in M]: (params: MobileCoreMethods[K]['params']) => Promise<MobileCoreMethods[K]['result']>
}

type RelationMethod = 'relations.connect' | 'relations.remove' | 'relations.disconnect' | 'relations.setContextMode'

export interface MobileRelations {
  /** The workspace setting `panelRelationsEnabled`; on until it is known. */
  enabled(workspaceId: string): boolean
  subscribe(listener: () => void): () => void
}

/** Every context mode with its name, in menu order. */
export const CONTEXT_MODES: MobileContextMode[] = (Object.keys(CONTEXT_MODE_LABELS) as RelationContextMode[])
  .map((mode) => ({ mode, label: CONTEXT_MODE_LABELS[mode] }))

const roleOf = (type: string): RelationRole | undefined => panelDefinition(type)?.relation

/** How the app names what flows to a panel; null for what is gone and
 *  for an empty note, which gives nothing. */
function titleOf(doc: WorkspaceDocument, end: FlowEnd['end']): string | null {
  switch (end.kind) {
    case 'panel': return doc.panels[end.id]?.title ?? null
    case 'note': return findNote(doc, end.id)?.text.trim().split('\n')[0] || null
    case 'skill': return findSkill(doc, end.id)?.name ?? null
  }
}

/** What the app shows of a panel's part in relations; `enabled`: the
 *  workspace's relations are on. */
export function relationFieldsOf(doc: WorkspaceDocument, record: PanelRecord, enabled: boolean): Pick<MobilePanel, 'relatable' | 'execution' | 'contextMode' | 'contextModeLabel' | 'connected' | 'flowsTo'> {
  const role = roleOf(record.type)
  const contextMode = relationContextMode(record.fields)
  const flow = (direction: 'in' | 'out') => contextFlow(panelEnd(record.id), enabled ? Object.values(doc.relations) : [], direction)
  return {
    relatable: role !== undefined,
    execution: role?.execution === true,
    contextMode,
    contextModeLabel: CONTEXT_MODE_LABELS[contextMode],
    connected: flow('in').ends.flatMap(({ end, direct }): MobileConnected[] => {
      const title = titleOf(doc, end)
      return title === null ? [] : [{ end, title, direct }]
    }),
    flowsTo: flowPanels(flow('out'), doc.panels).map((panel) => panel.id),
  }
}

/** The document's relations as the app shows them: each with its curve on
 *  the canvas that shows both its ends, as the desktop draws it. */
export function relationsOf(doc: WorkspaceDocument): MobileRelation[] {
  const relations = Object.values(doc.relations)
  const paired = pairedRelations(relations)
  const curveOf = (relation: Relation): MobileRelationCurve | null => {
    for (const canvas of Object.values(doc.canvases)) {
      const nodeOf = (panelId: string) => {
        const at = canvasNodeOf(doc, panelId)
        return at?.canvas === canvas ? at.node : undefined
      }
      const idOf = (end: RelationEnd) => (end.kind === 'panel' ? nodeOf(end.id)?.id : end.id)
      const curve = relationCurve(relation, {
        panel: (id) => nodeOf(id)?.rect,
        item: (kind, id) => itemsOf(canvas, kind)[id]?.rect,
      }, paired.has(relation.id))
      const fromId = idOf(relation.from)
      const toId = idOf(relation.to)
      if (curve && fromId && toId && fromId !== toId) return { canvasId: canvas.id, fromId, toId, ...curve }
    }
    return null
  }
  return relations.map((relation) => ({ id: relation.id, curve: curveOf(relation) }))
}

export function createMobileRelations(settings: WorkspaceSettingsMirrors<WorkspaceSettings>): MobileRelations {
  return {
    enabled: (workspaceId) => settings.of(workspaceId)?.get('panelRelationsEnabled') ?? true,
    subscribe: (listener) => settings.subscribe(listener),
  }
}

export function createRelationHandlers(): Handlers<RelationMethod> {
  const store = (workspaceId: string) => documentStoreFor(workspaceId)
  return {
    async 'relations.connect'({ workspaceId, a, b }) {
      const doc = store(workspaceId)
      return !!doc && connect(doc, roleOf, a, b) !== null
    },
    async 'relations.remove'({ workspaceId, relationId }) {
      const doc = store(workspaceId)
      return !!doc && removeRelation(doc, relationId)
    },
    async 'relations.disconnect'({ workspaceId, panelId, source }) {
      const doc = store(workspaceId)
      return !!doc && disconnectSource(doc, panelId, source)
    },
    async 'relations.setContextMode'({ workspaceId, panelId, mode }) {
      const doc = store(workspaceId)
      return !!doc && setRelationContextMode(doc, panelId, mode)
    },
  }
}
