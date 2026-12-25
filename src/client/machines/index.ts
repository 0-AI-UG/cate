export {
  MachineList,
  backgroundWorkspaces,
  groupByMachine,
  workspaceLocation,
  type ClientMachine,
  type MachineGroup,
  type MachineListOptions,
  type MachineListSnapshot,
  type WorkspaceEntry,
} from './machineList'
export { MACHINES_DOCUMENT } from './machinesFile'
export { THIS_MACHINE, idOnMachine, machineOf, pairedWorkspaceId, workspaceIdOn } from './address'
export { reconcileSelection, selectionAfter, windowContent, type WindowContent } from './windowContent'
export { pairMachine, pairErrorMessage, pairingMachineId, type PairDeps } from './pairing'
export { createTrustStore, trustStore, type TrustApi, type TrustPrompt, type TrustStore } from './trust'
export { joinRunning, openTrusted, subscribeWorkspacePhase, workspacePhase, workspacePhaseOf, type OpeningDeps, type WorkspacePhase } from './opening'
export {
  closeWarning,
  forgetWarning,
  overlapOf,
  overlappedWorkspace,
  removeWarning,
  stopOverlapping,
  stopWarning,
  stopWorkspace,
  stopWorkspaceWarning,
  stoppingWarning,
  stoppingWorkspaces,
  workSummary,
  type ConfirmStop,
  type Overlap,
  type StoppingWorkspace,
} from './leaving'
export { RECONNECT_GRACE_MS, isReconnecting, placementChangesAt, workspacePlacement, type WorkspacePlacement } from './placement'
