// ui/client/layout/canvas public entry: the canvas view, its per-canvas view
// stores, the ports the shell installs, and the helpers shortcuts, the drag
// layer, the palette and the e2e harness use.

export { CanvasView, type CanvasViewProps } from './CanvasView'
export { CanvasPanelList } from './CanvasPanelList'
export { CanvasViewProvider, useCanvasView, useCanvasViewStore } from './context'
export { installCanvasSlots, canvasSlots, type CanvasSlots, type NodeDockProps } from './slots'
export { registerCanvasToolbarItem, registerNewItemView, registerSpawnFlyout, type CanvasToolbarItem, type CanvasToolbarItemProps, type NewItemView, type NewItemViewProps, type SpawnFlyout, type SpawnFlyoutProps } from './toolbarItems'
export { useCanvasToolbarAction, requestCanvasToolbarAction, type CanvasToolbarAction } from './toolbarAction'
export { CanvasToolbarButton } from './CanvasToolbarButton'
export { useCanvasUi, type CanvasTool } from './uiState'
export { useWorktreeMembership } from './worktree'
export { setCanvasPerfCounter } from './perf'

export {
  createCanvasView,
  type CanvasView as CanvasViewModel,
  type CanvasViewState,
  type CanvasViewActions,
  type CanvasViewStore,
  type CanvasDocumentSource,
  type CanvasClientStateSink,
  type ViewNode,
  type NodeAnimation,
  type SnapGuideLine,
  type Marquee,
  type PendingPlacement,
  type PlacementRequest,
  type PlacementAvailability,
  type PlacementChoice,
  type PlacementSubject,
  type PlacementOrigin,
} from './store'
export { canvasViewFor, setCanvasAnimations, resetCanvasViews } from './registry'
export { focusedNodeId, isSelected, selectionSize, soleSelectedItem, withLead } from './selection'
export { ZOOM_MIN, ZOOM_MAX, ZOOM_DEFAULT, ZOOM_STEP, PAN_STEP, NODE_CORNER_RADIUS, clampZoom } from './constants'
export {
  canvasHost,
  panelDefinition,
  panelDefaultSize,
  installCanvasDrag,
  canvasDrag,
  type CanvasHost,
  type CanvasDragPort,
  type CanvasDragState,
  type CanvasNodeDragSource,
  type CanvasTabDragSource,
} from './ports'
export { installCanvasSettings, canvasSetting, type CanvasSettingsSources } from './settings'
export { useCanvasSetting, useWorkspaceSetting } from './settingsHooks'
export {
  BUILTIN_WALLPAPERS,
  BUILTIN_WALLPAPER_PREFIX,
  installCanvasBackgroundPort,
  canvasBackgroundPort,
  type BuiltinWallpaper,
  type CanvasBackgroundPort,
} from './background/wallpapers'
export { installScreenshotPort, screenshotPort, type ScreenshotPort, type RecentScreenshot } from './screenshots'
export {
  primaryCanvasId,
  activeCanvasId,
} from './access'
export { addCanvasArea, addCanvasNote } from './items/create'
export { editItem } from './items/gesture'
export { beginSkillDrag } from './items/skillDrag'
export { beginNewPanelDrag } from './newPanelDrag'
export { createPanelOnCanvas, openFileOnCanvas, placeOnCanvas, inheritedCheckout, type CanvasCreateOptions, type CanvasPlaceOptions } from './actions'
export { canvasContainerFor } from './parts/dom'
export { isMouseWheel, type WheelLike } from './parts/wheelIntent'
export { createCanvasE2E, type CanvasE2E } from './e2e'
export { installCanvasRelationHost } from './relations'
