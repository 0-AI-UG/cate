export {
  createDocumentStore,
  type DocumentStore,
  type DocumentLink,
  type DocumentRemote,
  type ProposeOptions,
  type ProposeResult,
  type RefusedOp,
  type UndoState,
} from './store'
export {
  createClientStateStore,
  type CanvasSelection,
  type ClientState,
  type ClientStateStore,
  type Intent,
  type Viewport,
} from './clientState'
export { isClientAttentive, onClientAttention, setClientAttentive } from './attention'
export { noteClientActivity, reportPresence, watchOtherClients, type PresenceLink } from './presence'
export {
  attachDocument,
  attachDocuments,
  documentStoreFor,
  documentWorkspaceIds,
  clientStateFor,
  windowLayoutsFor,
  otherClientsOf,
  subscribeDocumentStores,
  documentStoresVersion,
} from './registry'

export { loadWorkspaceViews, type WorkspaceViewsStore } from './workspaceViews'
export {
  createWindowLayoutStore,
  placeInLayout,
  reconcileLayout,
  type LayoutSpot,
  type WindowLayouts,
  type WindowLayoutStore,
} from './windowLayout'
