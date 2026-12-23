// workspace/relations ui: the relation ports, the connected panels state an execution panel's view shows, and prompt references. Relation drawing is in ui/client/layout/canvas.

export { PanelRelationHandle } from './PanelRelationHandle'
export { RelationPort } from './RelationPort'
export { relationEndAttribute, relationTargetAt } from './useConnectionDrag'
export { PanelRelationSelector } from './PanelRelationSelector'
export { usePanelConnections, type ConnectedEnd, type PanelConnectionsState } from './usePanelConnections'
export { connectMenuItems, runConnectMenuItem } from './connectPanel'
export { useCanConnectFrom } from './rules'
export {
  connect,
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
  relationsEnabled,
  RelationCanvasProvider,
  useRelationCanvas,
  useRelationsEnabled,
  type RelationUiHost,
  type RelationDocument,
  type RelationPanelKind,
  type RelationCanvas,
} from './host'
