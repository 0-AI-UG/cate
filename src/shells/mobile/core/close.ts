// Mobile views register the same close guards the shared host runs for
// tabs and canvas descendants. The person's answer travels as `discard`.
import { registerPanelCloseGuard } from '@client/host'
import { terminalCloseGuard } from '@panels/terminal/client'

export function installMobileCloseGuards(): () => void {
  return registerPanelCloseGuard('terminal', terminalCloseGuard)
}
