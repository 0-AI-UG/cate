// workspace/relations ui: the relation handle, the connected panels state an execution panel's view shows, and prompt references. Relation drawing is in ui/client/layout/canvas.

export { PanelRelationHandle } from './PanelRelationHandle'
export { PanelRelationSelector } from './PanelRelationSelector'
export { usePanelConnections, CONTEXT_MODE_LABELS, type PanelConnectionsState } from './usePanelConnections'
export { connectMenuItems, connectPanelToExisting, runConnectMenuItem } from './connectPanel'
export { canConnectFrom, canConnectTo, connectTargets, useCanConnectFrom } from './rules'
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
  type RelationContextTransport,
} from './port'
export {
  installRelationUiHost,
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
