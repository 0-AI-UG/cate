// workspace/relations ui: the relation handle, the connected panels state an execution panel's view shows, and prompt references. Relation drawing is in ui/client/layout/canvas.

export { PanelRelationHandle } from './PanelRelationHandle'
export { PanelRelationSelector, manageConnection } from './PanelRelationSelector'
export { usePanelConnections, CONTEXT_MODE_LABELS, type PanelConnectionsState } from './usePanelConnections'
export { connectPanelToExisting } from './connectPanel'
export {
  addPlaceholderRelation,
  addRelation,
  moveRelation,
  removeRelation,
  setRelationContextMode,
} from './actions'
export { useRelationUi } from './state'
export {
  installRelationUiPort,
  relationUiPort,
  type RelationUiPort,
  type RelationMenuItem,
  type RelationContextTransport,
} from './port'
export {
  installRelationUiHost,
  relatable,
  relationRoleOf,
  relationUiHost,
  RelationCanvasProvider,
  useRelationCanvas,
  useRelationsEnabled,
  type RelationUiHost,
  type RelationDocument,
  type RelationPanelKind,
  type RelationCanvas,
} from './host'
