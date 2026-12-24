// The phone's panels close by the shared rules (`@client/host`), with nothing
// it could save itself.
import { registerPanelClose } from '@client/host'
import { editorWork } from '@panels/editor/client'
import { terminalWork } from '@panels/terminal/client'

export function installMobileCloseWork(): () => void {
  const stops = [
    registerPanelClose('terminal', { work: terminalWork }),
    registerPanelClose('editor', { work: editorWork }),
  ]
  return () => { for (const stop of stops) stop() }
}
