// Relations for the app (architecture 9.7): each workspace's relation graph as
// the app shows it, whether relations are on there (the workspace setting,
// mirrored per connection), and the core API that edits them with the shared
// edits (workspace/relations client) on the document mirror.

import { documentStoreFor } from '@client/document'
import { panelDefinition } from '@client/host'
import { panelConnectionCurve } from '@workspace/canvas/contract'
import { dockPanels, type CanvasNode, type PanelRecord, type PanelRelation, type WorkspaceDocument } from '@workspace/document/contract'
import { CONTEXT_MODE_LABELS, relationContextMode, relationGraph, relationGraphPanels, relationTargetIds, type RelationContextMode, type RelationRole } from '@workspace/relations/contract'
import { addRelation, disconnectPanels, removeRelation, setRelationContextMode } from '@workspace/relations/client'
import type { MobileContextMode, MobileCoreMethods, MobilePanel, MobileRelation, MobileRelationCurve } from '../contract'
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

/** What the app shows of a panel's part in relations; `enabled`: the
 *  workspace's relations are on. */
export function relationFieldsOf(doc: WorkspaceDocument, record: PanelRecord, enabled: boolean): Pick<MobilePanel, 'relatable' | 'execution' | 'contextMode' | 'contextModeLabel' | 'connected' | 'connectsTo'> {
  const role = roleOf(record.type)
  const execution = role?.execution === true
  const contextMode = relationContextMode(record.fields)
  const relations = Object.values(doc.relations)
  return {
    relatable: role !== undefined,
    execution,
    contextMode,
    contextModeLabel: CONTEXT_MODE_LABELS[contextMode],
    connected: enabled ? relationGraphPanels(relationGraph(record.id, relations, (id) => doc.panels[id], roleOf)).map((panel) => panel.id) : [],
    connectsTo: enabled && execution ? relationTargetIds(record.id, relations).filter((id) => doc.panels[id]) : [],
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

export function createMobileRelations(settings: WorkspaceSettingsMirrors<WorkspaceSettings>): MobileRelations {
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
    async 'relations.disconnect'({ workspaceId, panelId, otherId }) {
      const doc = store(workspaceId)
      if (!doc) return false
      disconnectPanels(doc, panelId, otherId)
      return true
    },
    async 'relations.setContextMode'({ workspaceId, panelId, mode }) {
      const doc = store(workspaceId)
      return !!doc && setRelationContextMode(doc, panelId, mode)
    },
  }
}
