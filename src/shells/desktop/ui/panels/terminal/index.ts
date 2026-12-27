// The terminal panel's client entry: registers the view, the close guard
// that asks before a running program dies and the view's fit and rendering
// reset actions.

import { registerPanelClose } from '@client/host'
import { registerPanelView } from '../../client/host/views'
import { terminalWork } from '@panels/terminal/client'
import { registerTerminalViewActions } from './viewActions'

registerPanelView('terminal', async () => {
  const [view, { loadWebgl }] = await Promise.all([import('./TerminalView'), import('./parts/xterm')])
  await loadWebgl()
  return view
})
registerPanelClose('terminal', { work: terminalWork })
registerTerminalViewActions()

export { installTerminalViewSettings, type TerminalSettingsSource } from './parts/settings'
