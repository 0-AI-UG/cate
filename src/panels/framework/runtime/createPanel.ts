// `createPanel(type, options)` on the runtime: builds the record through the
// type's definition and places it with one `addPanel` op, where
// `placeNewPanel` (framework contract) says.

import { randomUUID } from 'node:crypto'
import type { PanelId } from '@workspace/document/contract'
import type { DocumentService } from '@workspace/document/runtime'
import { buildPanel, createPanelKit, placeNewPanel, settleNewPanel, type AnyPanelDefinition, type PanelCreateOptions, type PanelKit } from '../contract'
import type { PanelRegistry } from './registry'

export interface PanelFactoryDeps {
  document: DocumentService
  registry: PanelRegistry
  newId?: () => string
}

export interface PanelFactory {
  /** Returns the new panel's id, or null when it could not be created. */
  /** `options` may carry the type's own create options (url, filePath). */
  createPanel(type: string, options?: PanelCreateOptions & Record<string, unknown>): PanelId | null
  readonly kit: PanelKit
}

export function createPanelFactory(deps: PanelFactoryDeps): PanelFactory {
  const newId = deps.newId ?? (() => randomUUID())
  const definitionOf = (type: string): AnyPanelDefinition => {
    const entry = deps.registry.get(type)
    if (!entry) throw new Error(`unknown panel type ${type}`)
    return entry.definition
  }

  const kit: PanelKit = createPanelKit({
    document: () => deps.document.get(),
    newId,
    definitionOf,
    add(record, placement = {}) {
      const { at, room } = placeNewPanel(deps.document.get(), definitionOf(record.type), placement, newId)
      try {
        deps.document.apply(room.length > 0 ? { kind: 'batch', changes: [...room, { kind: 'addPanel', record, at }] } : { kind: 'addPanel', record, at })
        return record.id
      } catch {
        return null
      }
    },
  })

  return {
    kit,
    createPanel(type, options = {}) {
      const definition = deps.registry.get(type)?.definition
      return definition ? buildPanel(definition, settleNewPanel(deps.document.get(), definition, options, newId), kit) : null
    },
  }
}
