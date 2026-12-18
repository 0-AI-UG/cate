// What the desktop preload exposes to the renderer as `window.cateDesktop`.
// Desktop IPC only: windows, device files, dialogs and OS actions, menus, the
// updater, capture, the drag ghost, raw pipes for the client's transports and
// the web partitions. No workspace work crosses it.

import type { ClientFeature, DeviceInfo } from '@kernel/rpc/contract'
import type { DeviceStore } from '@kernel/state/contract'
import type { ActionId, ContextMenuItem } from '@kernel/interaction/contract'
import type { GuestKeyPress, MenuModel } from './menu'
import type { FileRef } from '@workspace/files/contract'
import type { Machine, MachineSetup, RunningWork, RuntimeInstallProgress } from '@runtime/daemon/contract'
import type { PipeMessage } from './pipe'
import type { CanvasBackgroundData } from './canvasBackgrounds'

export type DesktopWindowKind = 'main' | 'detached'

export interface DesktopAppInfo {
  version: string
  platform: string
  arch: string
  isPackaged: boolean
  e2e: boolean
  /** The features to send in `hello` (12.2). */
  features: ClientFeature[]
  /** This device, for `hello`: its name and key fingerprint. */
  device: DeviceInfo
  /** The window asking. A detached window renders one document window. */
  window: { kind: DesktopWindowKind; workspaceId?: string; windowId?: string }
}

export interface Bounds { x: number; y: number; width: number; height: number }

/** A workspace quitting would stop, with the work that ends
 *  (client/workspaces `StoppingWorkspace`). */
export interface QuitStopping {
  workspaceId: string
  name: string
  work: RunningWork[]
  startsAgain: boolean
}

/** A message main asks a main window to show in-app; the answer is the
 *  index of the button chosen. */
export interface MessageBoxRequest {
  type?: 'none' | 'info' | 'error' | 'question' | 'warning'
  message: string
  detail?: string
  buttons: string[]
  defaultId?: number
  cancelId?: number
}

/** A detached window of a workspace document (`DocWindow` id). */
export interface DetachedWindowRef { workspaceId: string; windowId: string }

export interface WindowState { fullscreen: boolean; maximized: boolean; focused: boolean }

/** Commands that need Electron, scoped to the calling window. */
export type NativeAction =
  | 'newWindow'
  | 'closeWindow'
  | 'showMainWindow'
  | 'toggleFullscreen'
  | 'reloadWindow'
  | 'toggleDevTools'
  | 'documentation'
  | 'reportIssue'

export interface OpenDialogRequest {
  title?: string
  directory?: boolean
  multiple?: boolean
  filters?: { name: string; extensions: string[] }[]
  defaultPath?: string
}

export interface NotificationRequest {
  title: string
  body: string
  /** Echoed back on `onNotificationAction` when the notification is clicked. */
  action?: unknown
}

export type UpdateState = 'idle' | 'disabled' | 'checking' | 'available' | 'downloading' | 'downloaded' | 'up-to-date' | 'error'

export interface UpdateStatus {
  state: UpdateState
  version: string | null
  percent?: number
  message?: string
  /** This status answers an explicit check. */
  manual?: boolean
  /** The staged update prompt was dismissed for this app session. */
  dismissed?: boolean
}

export interface RecentScreenshot {
  id: string
  /** A small thumbnail data URL. */
  thumbnail: string
  /** An annotated copy, stored in a workspace: read and dragged through it. */
  ref?: FileRef
}

/** A panel drag that may leave its window (the drag ghost follows it). */
export interface DragPayload {
  workspaceId: string
  panelId: string
  title: string
  /** An inline `<svg>` icon, or empty. */
  iconSvg?: string
  size?: { width: number; height: number }
  /** The theme's colours, so the ghost window (which has no stylesheet of
   *  its own) looks like the drop feedback inside the app. */
  theme?: DragGhostTheme
}

/** CSS colour values the drag ghost draws with, read from the theme. */
export interface DragGhostTheme {
  /** `--drop-outline`, `--drop-fill`, `--drop-label`. */
  outline: string
  fill: string
  label: string
  /** The title strip: `--surface-2` behind `--text-primary`. */
  chrome: string
  text: string
}

export interface DragPointer {
  dragId: string
  payload: DragPayload
  /** Screen coordinates. */
  x: number
  y: number
}

/** A paired runtime to dial (structurally `NetworkTarget` of client/connections). */
export interface DesktopNetworkTarget {
  runtimeId: string
  endpoints: readonly ({ kind: 'lan'; address: string; port: number } | { kind: 'connect' })[]
}

/** A runtime install main runs, and how far it is (null: it ended).
 *  `target` is `local` for this device's, else the machine's `machineKey`. */
export interface InstallProgressEvent {
  target: string
  progress: RuntimeInstallProgress | null
}

/** Something ssh asks (a password, a passphrase, a one-time code). */
export interface MachinePrompt {
  id: string
  /** The machine as the person knows it. */
  machine: string
  /** ssh's own words. */
  prompt: string
}

export interface PairResult {
  runtimeId: string
  /** Where to reach the runtime; stored with the paired workspace. */
  endpoints: DesktopNetworkTarget['endpoints'][number][]
  /** The runtime's static key, pinned in known-runtimes. */
  publicKey: Uint8Array
}

export interface LoopbackRequest {
  runtimeId: string
  port: number
  /** The pipe to answer on: `pipes.open` after dialing, or `pipes.close(reason)`. */
  pipe: string
}

export interface AppPerfSnapshot {
  sampledAt: number
  windowMs: number
  focused: boolean
  totalCpu: number
  procs: { type: string; pid: number; cpu: number; memMB: number }[]
}

export interface DesktopPipes {
  /** Delivered in order; messages that arrive before the first listener are kept. */
  onMessage(pipe: string, listener: (message: PipeMessage) => void): () => void
  write(pipe: string, bytes: Uint8Array): void
  /** A loopback pipe the renderer dialed for main. */
  open(pipe: string): void
  close(pipe: string, reason?: string): void
}

export interface DesktopApi {
  app: {
    info(): Promise<DesktopAppInfo>
    /** Blocks quitting while client-local work runs (a file drop importing).
     *  Empty clears this window's blockers. */
    setQuitBlockers(labels: string[]): void
    /** Answers main before it quits: the workspaces of this window that stop
     *  once this device leaves them while work runs (`stoppingWorkspaces`). */
    onQuitPrepare(handler: () => Promise<QuitStopping[]>): () => void
    /** Quitting is confirmed: leave every workspace on purpose (7.4). */
    onQuitLeave(handler: () => Promise<void>): () => void
    /** Main asks this window to show a message (quitting, updates); the
     *  handler answers with the chosen button's index. */
    onShowMessage(handler: (request: MessageBoxRequest) => Promise<number>): () => void
    /** A path opened with the app (Finder, dock, argv): add and open it as a
     *  local workspace. Delivered once the renderer called `openRequestsReady`. */
    onOpenPath(listener: (path: string) => void): () => void
    onOpenUrl(listener: (url: string) => void): () => void
    openRequestsReady(): void
    perf(): Promise<AppPerfSnapshot | null>
    /** The app gained (a window of it took OS focus) or lost the person's
     *  attention. Assume attention until told otherwise. */
    onAttention(listener: (attentive: boolean) => void): () => void
  }
  /** `settings`, `ui-state`, `boot`, `workspaces`, `known-runtimes`, `workspace-views`, `window-layouts`. */
  device: DeviceStore
  windows: {
    /** Opens (or focuses) the native window for a detached document window,
     *  where this device last had it, else at `bounds`, else where the OS
     *  puts a new window. */
    open(ref: DetachedWindowRef & { bounds?: Bounds }): Promise<void>
    close(ref: DetachedWindowRef): Promise<void>
    focus(ref: DetachedWindowRef): Promise<void>
    list(): Promise<DetachedWindowRef[]>
  }
  /** The calling window. */
  window: {
    newMainWindow(): Promise<void>
    minimize(): Promise<void>
    toggleMaximize(): Promise<void>
    close(): Promise<void>
    setTitle(title: string): Promise<void>
    state(): Promise<WindowState>
    onState(listener: (state: WindowState) => void): () => void
    /** The user closed this detached window: the renderer applies the
     *  document op; the window closes when its document window goes. */
    onCloseRequested(listener: () => void): () => void
    /** Synchronous: any app window in native fullscreen (refuse detaching). */
    anyFullscreen(): boolean
    /** This window's zoom factor (the `uiScale` setting). Scales Cate's own
     *  chrome; webview guests keep their own zoom. */
    setZoomFactor(factor: number): void
  }
  menu: {
    barItems(): Promise<string[]>
    popupBarItem(index: number, x: number, y: number): Promise<void>
    runNativeAction(action: NativeAction): Promise<void>
    /** Replaces the native menu bar (and the keys it answers). */
    setModel(model: MenuModel): Promise<void>
    /** A menu pick, or a key forwarded from a web page (`guestKey`): an
     *  action to run. */
    onAction(listener: (action: ActionId, guestKey?: GuestKeyPress) => void): () => void
  }
  dialogs: {
    open(request: OpenDialogRequest): Promise<string[] | null>
    /** Picks an image and copies it into the managed wallpaper folder; its
     *  path, or null when cancelled or refused. */
    pickCanvasBackground(): Promise<string | null>
    /** A managed wallpaper's bytes, or null. */
    readCanvasBackground(path: string): Promise<CanvasBackgroundData | null>
  }
  os: {
    openExternal(url: string): Promise<void>
    /** Opens the device `settings.json` (client settings) in the OS. */
    openSettingsFile(): Promise<void>
    writeClipboard(text: string): Promise<void>
    readClipboard(): Promise<string>
    notify(notification: NotificationRequest): Promise<void>
    onNotificationAction(listener: (action: unknown) => void): () => void
  }
  updates: {
    status(): Promise<UpdateStatus>
    check(): Promise<void>
    dismiss(version: string): Promise<void>
    /** Clean up and install a downloaded update. False when unavailable or cancelled. */
    install(): Promise<boolean>
    onStatus(listener: (status: UpdateStatus) => void): () => void
  }
  analytics: {
    track(feature: string, props?: Record<string, string | number | boolean>): void
  }
  capture: {
    /** This window as PNG bytes; `rect` in window CSS pixels. */
    window(rect?: Bounds): Promise<Uint8Array | null>
    recentScreenshots(): Promise<RecentScreenshot[]>
    onRecentScreenshots(listener: (shots: RecentScreenshot[]) => void): () => void
    /** A recent OS screenshot as PNG bytes. */
    readRecentScreenshot(id: string): Promise<Uint8Array>
    dragRecentScreenshot(id: string): Promise<void>
    /** Adds an annotated copy (PNG bytes, stored at `ref`) to every window's stack. */
    addAnnotatedScreenshot(ref: FileRef, png: Uint8Array): Promise<RecentScreenshot>
  }
  drag: {
    /** Starts the ghost and the cross-window pointer; the drag id. */
    start(payload: DragPayload): Promise<string | null>
    /** A window under the pointer takes the drop; the payload, or null. */
    claim(dragId: string): Promise<DragPayload | null>
    /** The source released at `at` (screen px): whether another window
     *  claimed it, and whether `at` is over an app window. */
    end(dragId: string, at: { x: number; y: number }): Promise<{ claimed: boolean; overAppWindow: boolean }>
    cancel(dragId: string): Promise<void>
    onPointer(listener: (pointer: DragPointer) => void): () => void
    onEnded(listener: (dragId: string) => void): () => void
  }
  transports: {
    /** Pipe ids; bytes flow through `pipes`. */
    dialLocal(root: string, attachOnly?: boolean): Promise<string>
    /** The workspaces whose runtimes run on this machine now. */
    listLocal(): Promise<{ root: string }[]>
    dialMachine(machine: Machine, root: string): Promise<string>
    dialNetwork(target: DesktopNetworkTarget): Promise<string>
    dialLoopbackTcp(port: number): Promise<string>
    /** Pairs with a runtime from a pairing link or a typed code. */
    pair(request: { link: string; deviceName?: string }): Promise<PairResult>
    /** Main's loopback web proxy needs a pipe to a port of a runtime's machine. */
    onLoopbackRequest(listener: (request: LoopbackRequest) => void): () => void
  }
  /** Setting up a runtime on a machine this device runs commands on (the
   *  system `ssh`, `wsl.exe`), and what ssh asks the person on the way. */
  machines: MachineSetup & {
    onPrompt(listener: (prompt: MachinePrompt) => void): () => void
    /** A prompt main withdrew (ssh stopped waiting, or it timed out). */
    onPromptCancel(listener: (id: string) => void): () => void
    /** null: the person cancelled. */
    answerPrompt(id: string, answer: string | null): void
    /** The runtime installs running now (this device's and machines'). */
    installs(): Promise<InstallProgressEvent[]>
    onInstallProgress(listener: (event: InstallProgressEvent) => void): () => void
  }
  pipes: DesktopPipes
  web: {
    /** The workspace's browser partition, prepared for native networking or
     *  its protected proxy. This window serves any proxy loopback requests.
     *  `reachesClientNetwork`: the connection's (12.3). */
    partitionFor(workspace: { runtimeId: string; reachesClientNetwork: boolean }): Promise<string>
    release(workspace: { runtimeId: string }): Promise<void>
  }
  webgl: {
    request(panelId: string): Promise<boolean>
    release(panelId: string): void
  }
}
