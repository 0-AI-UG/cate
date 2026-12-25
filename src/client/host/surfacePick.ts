// A surface (the placeholder panel) becomes the type the person picks, in
// place: one `replacePanel` under the surface's id, which keeps its
// placement and the connections that still make sense for the type. The runtime disposes the surface session and
// starts the new one. Every shell's surface view picks through here.

import { applyOp, placementOf, type PanelId, type PanelRecord, type PanelType, type WorkspaceDocument } from '@workspace/document/contract'
import { buildPanel, createPanelKit, type AnyPanelDefinition, type PanelCreateOptions } from '@panels/framework/contract'
import { relationsAfterReplace } from '@workspace/relations/contract'
import { documentStoreFor } from '@client/document'
import { creatableDefinitions, panelDefinition } from './definitions'
import { newId } from './createPanel'
import type { CreationPick } from './creation'

/**
 * A fresh record of `type`, built the way `createPanel` builds one
 * (`buildPanel`), with a kit that captures the record instead of placing it.
 * With `id`, the record keeps that id (a surface becoming the picked type).
 */
export function freshRecord(
  doc: WorkspaceDocument,
  type: PanelType,
  options: PanelCreateOptions & Record<string, unknown> = {},
  id?: PanelId,
): PanelRecord | null {
  const definition = panelDefinition(type)
  if (!definition) return null
  let captured: PanelRecord | null = null
  const kit = createPanelKit({
    document: () => doc,
    newId,
    definitionOf: (other) => panelDefinition(other) ?? definition,
    add: (record) => { captured = record; return record.id },
  })
  buildPanel(definition, options, kit)
  const record = captured as PanelRecord | null
  return record && id ? { ...record, id } : record
}

/** The types a surface can become where it sits. */
export function surfaceChoices(doc: WorkspaceDocument, surfaceId: PanelId): AnyPanelDefinition[] {
  const placement = placementOf(doc, surfaceId)
  return creatableDefinitions({ onCanvas: placement?.kind === 'node' })
}

/** The record of `type` that replaces the surface (under its id), or null
 *  when the type cannot go where the surface sits. It is made in the picked
 *  checkout (`options`), else in the surface's own. */
export function surfaceReplacement(doc: WorkspaceDocument, surfaceId: PanelId, type: PanelType, options: CreationPick['options'] = {}): PanelRecord | null {
  const definition = panelDefinition(type)
  const surface = doc.panels[surfaceId]
  if (!definition?.creation || !surface) return null
  const placement = placementOf(doc, surfaceId)
  if (!definition.canLiveOnCanvas && placement?.kind === 'node') return null
  return freshRecord(doc, type, { ...(surface.worktreeId ? { worktreeId: surface.worktreeId } : {}), ...options }, surfaceId)
}

/** Turns the surface into `type`. False when it cannot go there or the op
 *  was refused. */
export function pickSurface(workspaceId: string, surfaceId: PanelId, type: PanelType, options?: CreationPick['options']): boolean {
  const store = documentStoreFor(workspaceId)
  const record = store ? surfaceReplacement(store.getSnapshot(), surfaceId, type, options) : null
  if (!store || !record) return false
  const replace = { kind: 'replacePanel', record } as const
  const doc = applyOp(store.getSnapshot(), replace).doc
  const relations = relationsAfterReplace(doc, (other) => panelDefinition(other)?.relation, record)
  return store.propose(relations.length ? { kind: 'batch', changes: [replace, ...relations] } : replace).ok
}
