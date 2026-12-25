// The desktop page bridge: what the desktop shell's preload hands the renderer
// for browser views. Webviews live in the renderer, but their webContents, the
// page driver, downloads and the Chrome password import live in
// desktop main. No workspace work crosses it: passwords come from the runtime
// through `browserData`, and the view hands main only what one page needs.

import type { BrowserDialog, BrowserDriverResult, BrowserPageIdentity } from './automation'
import type { BrowserCredentialImport, BrowserDownloadEntry } from './types'

/** A guest webContents this window hosts, bound to its panel tab. */
export interface BrowserGuestRef extends BrowserPageIdentity {
  webContentsId: number
}

export interface BrowserChromeProfile {
  id: string
  appName: string
  profileName: string
}

export interface BrowserChromeProfiles {
  /** Reading a Chrome profile directly works on macOS only; elsewhere, CSV. */
  directImportSupported: boolean
  profiles: BrowserChromeProfile[]
}

/** Rows read from Chrome, handed to `browserData.importPasswords`. */
export interface BrowserChromeImport {
  canceled?: boolean
  credentials: BrowserCredentialImport[]
  skipped: number
}


/** A guest's JavaScript dialog opened (`dialog`) or closed (null). */
export interface BrowserDialogEvent {
  webContentsId: number
  dialog: (BrowserDialog & { id: string }) | null
}

export type BrowserDownloadAction = 'cancel' | 'open' | 'show'

export type BrowserShortcutAction = 'reload' | 'reloadHard' | 'back' | 'forward' | 'focusUrl'

/** Password events from an isolated world in a guest frame. */
export interface BrowserPasswordEvent {
  webContentsId: number
  channel: 'focus' | 'submit'
  payload: unknown
}

export interface BrowserPageBridge {
  /** Sticky protection for an automated page, including between calls. */
  protectPage(webContentsId: number): Promise<void>
  preparePageDiscard(webContentsId: number): Promise<boolean>
  /** Binds the page driver to a guest (after its `dom-ready`). */
  attach(guest: BrowserGuestRef): Promise<void>
  /** Runs one page-driver method on a bound guest. */
  execute(guest: BrowserGuestRef, method: string, args: Record<string, unknown>): Promise<BrowserDriverResult>
  /** Restarts the guest's page when its main thread stopped yielding to the
   *  page driver (a script in an endless loop); true when it did. */
  restartIfHung(guest: BrowserGuestRef): Promise<boolean>
  /** Downloads `url` through the guest's partition. */
  download(guest: BrowserGuestRef, url: string): Promise<void>
  downloadAction(webContentsId: number, downloadId: string, action: BrowserDownloadAction): Promise<{ ok?: true; error?: string }>
  /** The bytes of a completed download, for the runtime's copy; null when it
   *  is gone or too large. */
  readDownload(webContentsId: number, downloadId: string): Promise<Uint8Array | null>
  /** Fills a credential into the password field the guest marked `targetId`. */
  fillCredential(webContentsId: number, targetId: string, origin: string, credential: { username: string; password: string }): Promise<{ ok?: true; error?: string }>
  /** Answers the JavaScript dialog `dialogId` the guest waits on (the person's answer). */
  answerDialog(webContentsId: number, dialogId: string, answer: { accept: boolean; text?: string }): Promise<void>
  onPassword(listener: (event: BrowserPasswordEvent) => void): () => void
  /** Dialogs of the guests this window hosts opening and closing. */
  onDialog(listener: (event: BrowserDialogEvent) => void): () => void
  /** Writes bytes for a file input to a private temp file; returns its path. */
  stageUpload(name: string, bytes: Uint8Array): Promise<string>
  /** Captures the guest's page as a PNG data URL (the view stores it in the
   *  workspace with `file.storeScreenshot`). */
  screenshot(webContentsId: number): Promise<{ dataUrl: string } | null>

  /** Downloads of the guests this window hosts. */
  onDownloads(listener: (event: { webContentsId: number; downloads: BrowserDownloadEntry[] }) => void): () => void
  /** A page asked for a new window (`window.open`, target=_blank). */
  onOpenTab(listener: (event: { openerWebContentsId: number; url: string }) => void): () => void
  /** Browser keys pressed while a guest had focus, or the Browser menu. */
  onShortcut(listener: (action: BrowserShortcutAction) => void): () => void

  chromeProfiles(): Promise<BrowserChromeProfiles>
  readChromePasswords(profileId: string): Promise<BrowserChromeImport>
  /** Asks for a Chrome password export CSV and reads it. */
  readChromePasswordCsv(): Promise<BrowserChromeImport>
}

/** IPC channel names between the shell preload and desktop main. */
export const BROWSER_PAGE_CHANNELS = {
  protectPage: 'cate:browser-page:protect',
  preparePageDiscard: 'cate:browser-page:prepare-discard',
  attach: 'cate:browser-page:attach',
  execute: 'cate:browser-page:execute',
  restartIfHung: 'cate:browser-page:restart-if-hung',
  download: 'cate:browser-page:download',
  downloadAction: 'cate:browser-page:download-action',
  readDownload: 'cate:browser-page:read-download',
  fillCredential: 'cate:browser-page:fill-credential',
  password: 'cate:browser-page:password',
  stageUpload: 'cate:browser-page:stage-upload',
  answerDialog: 'cate:browser-page:answer-dialog',
  dialog: 'cate:browser-page:dialog',
  screenshot: 'cate:browser-page:screenshot',
  downloads: 'cate:browser-page:downloads',
  openTab: 'cate:browser-page:open-tab',
  shortcut: 'cate:browser-page:shortcut',
  chromeProfiles: 'cate:browser-page:chrome-profiles',
  readChromePasswords: 'cate:browser-page:chrome-passwords',
  readChromePasswordCsv: 'cate:browser-page:chrome-password-csv',
} as const

/** Channels the guest preload uses. Kept literal in the preload itself, which
 *  must bundle self-contained. */
export const BROWSER_GUEST_CHANNELS = {
  passwordFocus: 'cate-browser-password-focus',
  passwordSubmit: 'cate-browser-password-submit',
  dirty: 'cate-browser-dirty',
  userInput: 'cate-browser-user-input',
  automationInput: 'cate-browser-automation-input',
  dialog: 'cate-browser-dialog',
} as const

/** The partition of a workspace's webviews. Its machine is part of the name:
 *  the same folder on two machines has the same workspace id. */
export function workspacePartition(machineId: string, workspaceId: string): string {
  return `persist:ws-${machineId}-${workspaceId}`
}
