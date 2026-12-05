// Relations for the app (architecture 9.7): each workspace's relation graph as
// the app shows it, whether relations are on there (the workspace setting,
// mirrored per connection), and the core API that edits them with the shared
// edits (workspace/relations client) on the document mirror.

import { documentStoreFor } from '@client/document'
import { panelDefinition } from '@panels/definitions'
import { panelConnectionCurve } from '@workspace/canvas/contract'
import { dockPanels, type CanvasNode, type PanelRecord, type PanelRelation, type WorkspaceDocument } from '@workspace/document/contract'
import { relationContextMode, type RelationRole } from '@workspace/relations/contract'
import { addRelation, removeRelation, setRelationContextMode } from '@workspace/relations/client'
import type { MobileCoreMethods, MobilePanel, MobileRelation, MobileRelationCurve } from '../contract'
import type { MobileWorkspaceSettings } from './workspaceSettings'

type Handlers<M extends keyof MobileCoreMethods> = {
  [K in M]: (params: MobileCoreMethods[K]['params']) => Promise<MobileCoreMethods[K]['result']>
}

type RelationMethod = 'relations.connect' | 'relations.remove' | 'relations.setContextMode'

export interface MobileRelations {
  /** The workspace setting `panelRelationsEnabled`; on until it is known. */
  enabled(workspaceId: string): boolean
  subscribe(listener: () => void): () => void
}

const roleOf = (type: string): RelationRole | undefined => panelDefinition(type)?.relation

/** What the app shows of a panel's part in relations. */
export function relationFieldsOf(record: PanelRecord): Pick<MobilePanel, 'relatable' | 'execution' | 'contextMode'> {
  const role = roleOf(record.type)
  return {
    relatable: role !== undefined,
    execution: role?.execution === true,
    contextMode: relationContextMode(record.fields),
  }
}

/** The relation's curve on the canvas whose nodes hold both its panels,
 *  as the desktop draws it. */
function curveOf(doc: WorkspaceDocument, relation: PanelRelation): MobileRelationCurve | null {
  for (const canvas of Object.values(doc.canvases)) {
    const nodeOf = (panelId: string): CanvasNode | undefined =>
      Object.values(canvas.nodes).find((node) => dockPanels(node.dock).includes(panelId))
    const from = nodeOf(relation.fromPanelId)
    const to = nodeOf(relation.toPanelId)
    if (!from || !to) continue
    if (from.id === to.id) return null
    const curve = panelConnectionCurve(from.rect, to.rect, relation.fromSide, relation.toSide, relation.waypoint)
    return curve && { canvasId: canvas.id, fromNodeId: from.id, toNodeId: to.id, ...curve }
  }
  return null
}

/** The document's relations as the app shows them. */
export function relationsOf(doc: WorkspaceDocument): MobileRelation[] {
  return Object.values(doc.relations).map((relation) => ({
    id: relation.id,
    fromPanelId: relation.fromPanelId,
    toPanelId: relation.toPanelId,
    curve: curveOf(doc, relation),
  }))
}

export function createMobileRelations(settings: MobileWorkspaceSettings): MobileRelations {
  return {
    enabled: (workspaceId) => settings.of(workspaceId)?.get('panelRelationsEnabled') ?? true,
    subscribe: (listener) => settings.subscribe(listener),
  }
}

export function createRelationHandlers(): Handlers<RelationMethod> {
  const store = (workspaceId: string) => documentStoreFor(workspaceId)
  return {
    async 'relations.connect'({ workspaceId, fromPanelId, toPanelId }) {
      const doc = store(workspaceId)
      return !!doc && addRelation(doc, roleOf, fromPanelId, toPanelId) !== null
    },
    async 'relations.remove'({ workspaceId, relationId }) {
      const doc = store(workspaceId)
      return !!doc && removeRelation(doc, relationId)
    },
    async 'relations.setContextMode'({ workspaceId, panelId, mode }) {
      const doc = store(workspaceId)
      return !!doc && setRelationContextMode(doc, panelId, mode)
    },
  }
}
