// Wires the relation UI (workspace/relations/ui) to this client: documents,
// settings, panel definitions, the placeholder and creation, and the panel
// menu's "Connect to".
// The shell calls it once.

import { documentStoreFor, subscribeDocumentStores } from '@client/document'
import { panelEnd } from '@workspace/document/contract'
import { placeholderDefinition, registerPanelMenuItems } from '@client/host'
import { connectMenuItems, installRelationUiHost, runConnectMenuItem } from '../../../workspace/relations'
import { canvasHost } from './ports'
import { workspaceSettingsSource } from './settings'

export function installCanvasRelationHost(): () => void {
  installRelationUiHost({
    document: (workspaceId) => documentStoreFor(workspaceId),
    subscribeDocuments: subscribeDocumentStores,
    relationsEnabled: (workspaceId) => {
      const source = workspaceSettingsSource(workspaceId)
      return source ? { get: () => source.get('panelRelationsEnabled'), subscribe: (listener) => source.subscribe(listener) } : null
    },
    definitions: () => canvasHost().definitions(),
    placeholder: () => placeholderDefinition({ onCanvas: true }),
    createPanel: (workspaceId, type, options) => canvasHost().createPanel(workspaceId, type, options),
  })
  return registerPanelMenuItems({
    items: ({ workspaceId, record }) => connectMenuItems(workspaceId, panelEnd(record.id)),
    run: (id, { workspaceId, record }) => runConnectMenuItem(workspaceId, panelEnd(record.id), id),
  })
}
