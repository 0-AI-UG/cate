// Paths and URLs opened with the app (Finder "Open With", the dock, a web
// link handed to Cate, a scanned pairing link). A path is added and opened as
// a local workspace, a web URL opens in a browser panel and a pairing link in
// "Connect to a Computer": all by the main window's renderer, once it said
// it listens. Requests before that are queued. Register before app ready:
// macOS sends `open-file` early.

import fs from 'node:fs'
import type { WebContents } from 'electron'
import { isPairingLink } from '@runtime/pairing/contract'

/** The real path of a folder the person opens, so one folder reached two
 *  ways (a symlink, `c:` and `C:`) is one workspace; the path as given when
 *  it cannot be resolved (the runtime then says it is missing). */
export function realPath(p: string): string {
  try {
    return fs.realpathSync.native(p)
  } catch {
    return p
  }
}

interface OpenRequestTarget {
  contents: WebContents
  focus(): void
}

export interface OpenRequestsDeps {
  /** The main window to deliver to, if any. */
  target(): OpenRequestTarget | undefined
  /** Open a main window when a URL arrives with none (after startup). */
  createMainWindow(): void
  started(): boolean
  channels: { path: string; url: string }
  focusOnDeliver: boolean
}

/** A web URL, or a pairing link (the pairing QR code's). */
function isOpenableUrl(url: string): boolean {
  if (isPairingLink(url)) return true
  try {
    const protocol = new URL(url).protocol
    return protocol === 'http:' || protocol === 'https:'
  } catch {
    return false
  }
}

export function createOpenRequests(deps: OpenRequestsDeps) {
  const pending: { kind: 'path' | 'url'; value: string }[] = []
  const ready = new WeakSet<WebContents>()

  const flush = () => {
    const target = deps.target()
    if (!target || !ready.has(target.contents) || target.contents.isDestroyed() || pending.length === 0) return
    if (deps.focusOnDeliver) target.focus()
    for (const request of pending.splice(0)) {
      target.contents.send(request.kind === 'path' ? deps.channels.path : deps.channels.url, request.value)
    }
  }

  const openUrl = (url: string) => {
    if (!isOpenableUrl(url)) return
    pending.push({ kind: 'url', value: url })
    if (!deps.target() && deps.started()) deps.createMainWindow()
    flush()
  }

  return {
    openPath(path: string) {
      pending.push({ kind: 'path', value: realPath(path) })
      flush()
    },
    openUrl,
    /** Windows/Linux deliver protocol launches in argv, including cold starts. */
    openUrlsFromArgs(args: readonly string[]) {
      for (const arg of args) if (arg.startsWith('cate://')) openUrl(arg)
    },
    /** The renderer listens (again, after a reload). */
    markReady(contents: WebContents) {
      if (!ready.has(contents)) {
        ready.add(contents)
        contents.on('did-start-navigation', (details) => {
          if (details.isMainFrame && !details.isSameDocument) ready.delete(contents)
        })
      }
      flush()
    },
    flush,
  }
}

export type OpenRequests = ReturnType<typeof createOpenRequests>
