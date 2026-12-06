// The browser panel type (architecture 10.2, 11.3). Pure: the daemon imports it.

import { channel } from '@kernel/rpc/contract'
import { storedShortcut } from '@kernel/interaction/contract'
import { definePanel, type PanelCreateOptions } from '@panels/framework/contract'
import type { JsonObject } from '@workspace/document/contract'
import { BROWSER_KEYS, BROWSER_SURFACE_FEATURES, browserApi } from '@services/browser/contract'
import type { BrowserOp, BrowserSnapshot } from './contract'

/** A browser on `url`; the start page when omitted. */
interface BrowserCreateOptions extends PanelCreateOptions {
  url?: string
}

export default definePanel({
  type: 'browser',
  label: 'Browser',
  icon: 'globe',
  defaultSize: { width: 640, height: 500 },
  minimumSize: { width: 400, height: 300 },
  dropSize: { width: 540, height: 420 },
  canLiveOnCanvas: true,
  navigable: true,
  creation: { order: 2, key: storedShortcut('b', { command: true, shift: true }), toolbar: true },
  // The webview is the page: keep it mounted while its canvas card is culled or
  // its dock tab is hidden, so page state stays the same for user and agent.
  // Page operations run on a client with a page driver (`code.*` cells too).
  surface: { ops: BROWSER_SURFACE_FEATURES },
  opens: ['url'],
  defaultTitle: 'Browser',
  fields: (options: BrowserCreateOptions): JsonObject => (options.url ? { url: options.url } : {}),
  channel: channel<BrowserSnapshot, Partial<BrowserSnapshot>, BrowserOp>(),
  api: browserApi,
  // Cmd+R reloads; Cmd+=/-/0 zoom the page, not the canvas.
  claimsShortcuts: ['renamePanel', 'zoomIn', 'zoomOut', 'zoomReset'],
  commands: [
    { id: 'reload', title: 'Browser: Reload', keyHint: BROWSER_KEYS.reload, menu: true, op: { kind: 'history', action: 'reload' } },
    { id: 'reloadHard', title: 'Browser: Force Reload', keyHint: BROWSER_KEYS.reloadHard, menu: true, op: { kind: 'history', action: 'reloadHard' } },
    { id: 'back', title: 'Browser: Back', keyHint: BROWSER_KEYS.back, menu: true, op: { kind: 'history', action: 'back' } },
    { id: 'forward', title: 'Browser: Forward', keyHint: BROWSER_KEYS.forward, menu: true, op: { kind: 'history', action: 'forward' } },
  ],
  describe: (record) => (typeof record.fields.url === 'string' ? record.fields.url : undefined),
  relation: {
    referenceDetail: (record) => typeof record.fields.url === 'string' ? record.fields.url : undefined,
  },
})
