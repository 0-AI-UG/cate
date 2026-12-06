// The terminal panel's client entry: registers the view, the close guard
// that asks before a running program dies and the view's fit and rendering
// reset actions.

import { registerPanelCloseGuard } from '@client/host'
import { registerPanelView } from '../../client/host/views'
import { terminalCloseGuard } from './confirmClose'
import { registerTerminalViewActions } from './viewActions'

registerPanelView('terminal', () => import('./TerminalView'))
registerPanelCloseGuard('terminal', terminalCloseGuard)
registerTerminalViewActions()

export { confirmCloseTerminals, runningProcess, terminalCloseGuard } from './confirmClose'
export { installTerminalViewSettings, type TerminalSettingsSource } from './parts/settings'
