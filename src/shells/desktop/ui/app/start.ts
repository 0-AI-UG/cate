// Wiring ui/app does once per window at start: its actions, the settings
// pages it registers, and its hooks into client/host's panel reveal.

import { registerBuiltinActions } from './actions/builtin'
import { registerCanvasActions } from './actions/canvas'
import { registerWorkspaceActions } from './actions/workspace'
import { installNavigationHooks } from './navigation'
import { registerDockActions } from '../client/layout/dock'
import { registerDefaultSettingsPages } from './settings/defaultPages'

export function startClientUi(): () => void {
  const stops = [registerBuiltinActions(), registerCanvasActions(), registerWorkspaceActions(), registerDockActions(), registerDefaultSettingsPages(), installNavigationHooks()]
  return () => { for (const stop of stops.splice(0)) stop() }
}
