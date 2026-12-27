// client/host public entry: the panel side of the client core: definitions,
// session handles, creating, closing, focusing, revealing and moving panels
// into the dock, panel targeting, opening links, creation menus, panel
// menus and the action registry. No UI: each shell hosts panels in its own UI.

export {
  registerPanelDefinitions,
  panelDefinition,
  panelCheckoutHooks,
  panelDefinitions,
  panelLabel,
  panelMinimumSize,
  panelDefaultSize,
  panelDropSize,
  canLiveOnCanvas,
  keepsMounted,
  creatableDefinitions,
  panelTypeOpening,
  agentHostType,
  hostsAgent,
  placeholderDefinition,
  MIN_PANE_SIZE,
} from './definitions'
export {
  attachSessions,
  acquireSession,
  followSession,
  sessionOwner,
  sessionSnapshot,
  subscribeSessions,
  type ConnectionLookup,
} from './sessions'
export { demandSurface, isSurfaceDemanded, demandedSurfaces, subscribeDemandedSurfaces } from './surfaceDemand'
export { registerSurface, runSurfaceRequest, serveSurfaces, type SurfaceHandler } from './surfaces'
export { keepMountedPanelIds, setEqual } from './keepMounted'
export { createPanel, clientPanelKit, inheritedCheckout, newId } from './createPanel'
export { askRemoveArea, createArea, createAreaAt, createNote, giveSkill, mergeSkills, moveArea, moveOnCanvas, notePanels, placeSkill, removeArea, removeCanvasItem, removeFromCanvas, removeNote, removeSkill, sendNoteToAgent, updateArea, updateCanvasItem, updateNote, updateSkill } from './areas'
export { areaAround, freeSpot, makeRoom, planSpots, spotContext, subjectSize } from './nodeSpot'
export { freshRecord, pickSurface, surfaceChoices, surfaceReplacement } from './surfacePick'
export { openLink, openClickedLink, installLinkSettings, type LinkSettings, type LinkTarget, type OpenLinkOptions, type OpenedLink } from './links'
export { markdownLinkTarget, markdownPath } from './markdownLinks'
export { askClose, closeLosses, closePanel, closePanels, registerPanelClose, sendClose, type CloseAnswer, type CloseContext, type KeptPanels, type PanelClose, type PanelWork } from './close'
export { activeTabOf, dockLeaf, focusPanel, focusedPanelId, focusedLeafIn, focusedLeafPanelId, newPanelNear, activatePanel } from './focus'
export { canMoveIntoDock, moveIntoDock } from './moveIntoDock'
export { movePanelToWorktree } from './worktree'
export { revealPanel, peekPanel, endPeek, installRevealHooks, CANVAS_REVEAL_INTENT, type RevealHooks } from './reveal'
export {
  registerActions,
  actionPanel,
  actionSupported,
  canRunAction,
  runAction,
  availableActions,
  subscribeActions,
  actionsVersion,
  requestPanelRename,
  onPanelRenameRequest,
  requestPanelShortcut,
  onPanelShortcut,
  type ActionBinding,
  type ActionContext,
} from './actions'
export { registerPanelActions, newPanelActionId, panelCommandActionId } from './panelActions'
export { worktreeChoices, creationMenuItems, creationPick, type WorktreeChoice, type CreationPick } from './creation'
export {
  requestPanelTarget,
  pickPanelPlace,
  pickNewPanelPlace,
  createPanelFrom,
  installCanvasTargetPicker,
  type PanelPlace,
  type PanelTarget,
  type PanelTargetAvailability,
  type PanelTargetRequest,
  type CanvasTargetPicker,
  type CanvasTargetRequest,
  type CanvasTargetChoice,
} from './panelTargetPicker'
export { panelRowLabel, renamePanel } from './panelTitle'
export { panelMenuItems, runPanelMenuItem, registerPanelMenuItems, type PanelMenuContext, type PanelMenuContribution } from './panelMenu'
