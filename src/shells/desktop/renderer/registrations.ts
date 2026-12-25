// What the desktop renderer registers into the slots other modules own, once
// per window before the first render: every panel view, the client's
// workspace views, the review and agent changes openers, file drops, native
// window actions and the menu bar sync.

import { defineActions, storedShortcut } from '@kernel/interaction/contract'
import { pickPanelPlace, registerActions, revealPanel } from '@client/host'
import { installFileDropHandler } from '../ui/client/layout/drag'
import { installReviewOpener, openDroppedFiles, registerWorkspaceViews } from '../ui/app'
import { setAgentChangesOpener } from '../ui/services/agents'
import { openAgentChanges } from '@panels/review/client'
import type { DesktopApi, NativeAction } from '../contract'
import { useUIStore } from '../ui/app/state/uiStore'
import { quitBlockers } from './quitBlockers'
import { syncMenuModel } from './menuModel'

// Every panel view registers itself on import.
import '../ui/panels/terminal'
import '../ui/panels/editor'
import '../ui/panels/browser'
import '../ui/panels/review'
import '../ui/panels/canvas'
import '../ui/panels/surface'

// --- Window actions ---------------------------------------------------------------

/** What the main process runs for this window. */
const WINDOW_ACTIONS = defineActions({
  newWindow: { title: 'New Window', key: storedShortcut('n', { command: true, shift: true }), menu: { bar: 'file', group: 'window' } },
  closeWindow: { title: 'Close Window', key: storedShortcut('w', { command: true, shift: true }), menu: { bar: 'file', group: 'close', order: 1 }, keys: { noRepeat: true, fromGuests: true } },
  showMainWindow: { title: 'Main Window', menu: { bar: 'window', group: 'main' } },
  toggleFullscreen: { title: 'Toggle Full Screen', key: storedShortcut('f', { command: true, control: true }), menu: { bar: 'view', group: 'window' } },
  reloadWindow: { title: 'Force Reload Window', menu: { bar: 'view', group: 'dev' } },
  toggleDevTools: { title: 'Toggle Developer Tools', key: storedShortcut('i', { command: true, option: true }), menu: { bar: 'view', group: 'dev' } },
  documentation: { title: 'Cate Documentation', menu: { bar: 'help', group: 'links' } },
  reportIssue: { title: 'Report Issue…', menu: { bar: 'help', group: 'links' } },
})

// --- Registration -----------------------------------------------------------------

export function registerDesktopRenderer(api: DesktopApi): () => void {
  installReviewOpener(async (request) => {
    useUIStore.getState().openOverlay({ view: 'pullRequests', section: JSON.stringify(request) })
  })
  installFileDropHandler({
    openFiles: openDroppedFiles,
    // A copy is client-local work: quitting waits for it.
    importing(_workspaceId, done) {
      const release = quitBlockers.hold('Copying dropped files')
      void done.then(release, release)
    },
  })
  const native = (action: NativeAction) => ({ run: () => api.menu.runNativeAction(action) })
  const stops = [
    registerWorkspaceViews(),
    registerActions(WINDOW_ACTIONS, {
      newWindow: native('newWindow'),
      closeWindow: native('closeWindow'),
      showMainWindow: native('showMainWindow'),
      toggleFullscreen: native('toggleFullscreen'),
      reloadWindow: native('reloadWindow'),
      toggleDevTools: native('toggleDevTools'),
      documentation: native('documentation'),
      reportIssue: native('reportIssue'),
    }),
    syncMenuModel(api),
    setAgentChangesOpener(async (request) => {
      // A new Review at a picked spot, or an existing one to retarget.
      const place = await pickPanelPlace({ workspaceId: request.workspaceId, panelType: 'review', availability: 'both', sourcePanelId: request.panelId })
      // Cancelling the placement is not a failure.
      if (!place) return true
      const id = await openAgentChanges({ ...request, ...(place.kind === 'new' ? { at: place.at } : { reviewPanelId: place.panelId }) })
      if (id) void revealPanel(request.workspaceId, id)
      return id !== null
    }),
  ]
  return () => {
    for (const stop of stops.splice(0)) stop()
    installReviewOpener(null)
    installFileDropHandler(null)
  }
}
