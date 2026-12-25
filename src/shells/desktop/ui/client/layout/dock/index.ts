// ui/client/layout/dock public entry: the dock views over the document's dock
// trees (windows and canvas node mini docks) and the slots other modules
// decorate tabs through.

export { DockView, dockKey, type DockViewProps } from './DockView'
export { EmptyDockChooser } from './EmptyDockChooser'
export { SurfaceChoiceList } from './SurfaceChoiceList'
export { pickCreation } from './pickCreation'
export { DockTabStack, type DockTabStackProps } from './DockTabStack'
export { DockTabBar, TabPill, type DockTabBarProps } from './DockTabBar'
export { DockLayout } from './DockLayout'
export { DockSplitContainer } from './DockSplitContainer'
export { NewTabButton } from './NewTabMenu'
export { useDockTabActions, type DockTabActionsParams } from './useDockTabActions'
export { DOCK_ACTIONS, registerDockActions } from './actions'
export {
  layoutMinimum,
  canSplitLayout,
  canSplitPane,
  clampSplitDelta,
  SPLIT_DIVIDER_SIZE,
  MIN_PANE_SIZE,
  type PanelTypeOf,
} from './sizing'
export {
  registerTabAccessory,
  tabAccessories,
  registerTabBarStatus,
  tabBarStatuses,
  type TabAccessory,
  type TabBarStatus,
} from './decorations'
