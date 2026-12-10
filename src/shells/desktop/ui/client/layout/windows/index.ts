// ui/client/layout/windows public entry: document windows drawn in client
// windows, native detached windows kept in step through the shell's
// WindowsPort, moving a panel into a new window, closing a window, and the
// cross-window panel index.

export { WindowView, MainWindowView, installWindowReveal, type WindowViewProps } from './WindowView'
export { syncDetachedWindows, openWindowAt } from './windowSync'
export { closeDetachedWindow } from './closeWindow'
export { canOpenWindow, moveIntoNewWindow } from './detach'
export { clampToScreens, type ScreenArea } from './bounds'
export { installWindowsPort, windowsPort, type WindowsPort, type WindowRef } from './ports'
export {
  panelWindowIndex,
  panelsByWindow,
  detachedWindows,
  windowTitle,
} from './panelIndex'
