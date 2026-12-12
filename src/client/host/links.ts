// Opening a clicked link, wherever it was clicked (a terminal, a markdown
// preview, a URL opened with the app). A web URL opens in the workspace's
// panel type that opens URLs, or in the client's system browser when asked
// to; a loopback URL names the runtime's machine (architecture D10, 12.3),
// which only a loopback-routed webview reaches, so it never leaves Cate. A
// file opens in the panel already showing it, else in a new panel of the type
// that opens files. A new panel is placed from the panel the link was clicked
// in (`createPanelFrom`). A clicked web link opens where this client's
// `linkOpenTarget` setting says, asking on the first click and remembering
// the answer (`openClickedLink`).

import { clientUi } from '@kernel/interaction'
import { runtimeFor, tryRuntimeFor } from '@kernel/rpc/client'
import { isLoopbackUrl } from '@runtime/tunnel/contract'
import type { LinkOpenTarget } from '@services/browser/contract'
import { withPanelWorkingOn } from '@panels/framework/contract'
import type { PanelId } from '@workspace/document/contract'
import { documentStoreFor } from '@client/document'
import { panelDefinition, panelTypeOpening } from './definitions'
import { createPanelFrom } from './panelTargetPicker'
import { revealPanel } from './reveal'

declare module '@kernel/interaction/contract' {
  interface ClientUi {
    /** Where a clicked web link opens; the answer is remembered. */
    promptLinkOpen(url: string): Promise<'cate' | 'external' | 'cancel'>
  }
}

/** The slice of the client settings store link opening uses
 *  (`ClientSettingsStore` from kernel/settings satisfies it). */
export interface LinkSettings {
  get(key: 'linkOpenTarget'): LinkOpenTarget
  set(key: 'linkOpenTarget', value: LinkOpenTarget): unknown
}

let linkSettings: LinkSettings | null = null

/** The shell installs its client settings store at start. Without one every
 *  clicked web link asks. */
export function installLinkSettings(next: LinkSettings | null): void {
  linkSettings = next
}

export type LinkTarget =
  | { kind: 'url'; url: string }
  /** An absolute path; `line` and `column` are 1-based. */
  | { kind: 'file'; path: string; line?: number; column?: number }

export interface OpenLinkOptions {
  /** The panel the link was clicked in: a new panel is placed from it. */
  from?: PanelId
  /** A web URL opens in the system browser (a loopback URL still does not). */
  external?: boolean
  /** Places a new panel without asking (a file opened from a list or a
   *  drop): gets the type and its create options. Without it the new panel
   *  is placed from `from` (`createPanelFrom`). */
  place?: (type: string, options: Record<string, unknown>) => PanelId | null
}

/** Where a link opened: the panel, `external` for the system browser, or
 *  null when nothing opened (no panel type for it, or the person cancelled
 *  the placement). */
export type OpenedLink = PanelId | 'external' | null

export async function openLink(workspaceId: string, target: LinkTarget, options: OpenLinkOptions = {}): Promise<OpenedLink> {
  if (target.kind === 'url') {
    const type = panelTypeOpening('url')
    const loopback = isLoopbackUrl(target.url)
    if (!loopback && (options.external || !type)) {
      clientUi().openExternal(target.url)
      return 'external'
    }
    return type ? await createFrom(workspaceId, type, { url: target.url }, options) : null
  }
  const type = panelTypeOpening('file')
  if (!type) return null
  const store = documentStoreFor(workspaceId)
  const definition = panelDefinition(type)
  if (!store || !definition) return null
  // Without the runtime's answer about links only the paths themselves count.
  const realPaths = async (paths: string[]) => {
    try { return await runtimeFor(workspaceId).file.realPaths({ paths }) } catch { return paths }
  }
  return withPanelWorkingOn(() => store.getSnapshot(), definition, target.path, realPaths, async (existing) => {
    const panelId = existing?.id ?? await createFrom(workspaceId, type, { filePath: target.path }, options)
    if (!panelId) return null
    if (existing) void revealPanel(workspaceId, existing.id)
    if (target.line !== undefined) {
      // The `opens: ['file']` session contract: `openFile {path, line?, column?}`.
      const op = { kind: 'openFile', path: existing?.path ?? target.path, line: target.line, column: target.column ?? 1 }
      void tryRuntimeFor(workspaceId)?.session.op({ panelId, op }).catch(() => {})
    }
    return panelId
  })
}

function createFrom(workspaceId: string, type: string, createOptions: Record<string, unknown>, options: OpenLinkOptions): PanelId | null | Promise<PanelId | null> {
  return options.place ? options.place(type, createOptions) : createPanelFrom(workspaceId, options.from, type, createOptions)
}

/** A link the person clicked or tapped: a web URL opens where the
 *  `linkOpenTarget` setting says (asking the first time and remembering);
 *  `external` forces the system browser (Cmd/Ctrl+Shift+click). False when
 *  nothing opened. */
export async function openClickedLink(workspaceId: string, target: LinkTarget, options: OpenLinkOptions = {}): Promise<boolean> {
  if (target.kind === 'url' && !options.external && !isLoopbackUrl(target.url)) {
    let where = linkSettings?.get('linkOpenTarget') ?? 'ask'
    if (where === 'ask') {
      const choice = await clientUi().promptLinkOpen(target.url)
      if (choice === 'cancel') return false
      linkSettings?.set('linkOpenTarget', choice)
      where = choice
    }
    return (await openLink(workspaceId, target, { ...options, external: where === 'external' })) !== null
  }
  return (await openLink(workspaceId, target, options)) !== null
}
