// Mounting the client in a desktop window: every slot the
// client, panels and services own gets its desktop implementation here, in
// dependency order, before the first render. The main window and detached
// windows boot the same client; a detached window shows one document window
// of one workspace.

import * as Sentry from '@sentry/electron/renderer'
import { createLogger, installLogSink, type LogSink } from '@kernel/log/contract'
import { createElectronRendererSink } from '@kernel/log/desktop/renderer'
import { createClientSettingsStore, type ClientSettingsStore } from '@kernel/settings/client'
import { clientSettingsTable } from '../settings'
import { installClientSettings, machineSettingsFor } from '../ui/kernel/settings'
import { applyTheme, applyUiScale, installAppearanceHost, installErrorReporter, showMessage } from '../ui/kernel/interaction'
import { createShortcutRegistry, installClientUi, installShortcutRegistry } from '@kernel/interaction'
import type { NotificationAction } from '@kernel/interaction/contract'
import { eachConnection, watchForWake, type Connections } from '@client/connections'
import { startClientCore } from '@client/core'
import { documentStoreFor, noteClientActivity, setClientAttentive } from '@client/document'
import { installLinkSettings } from '@client/host'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import {
  createCanvasE2E,
  installCanvasBackgroundPort,
  installCanvasRelationHost,
  installCanvasSettings,
  installScreenshotPort,
} from '../ui/client/layout/canvas'
import { domDropEnvironment, installDragShell, installGestureLockWatchdog, setupCrossWindowDrops } from '../ui/client/layout/drag'
import { canOpenWindow, installWindowReveal, installWindowsPort, syncDetachedWindows } from '../ui/client/layout/windows'
import { onAgentsWorking } from '@services/agents/client'
import { attachNotifications } from '@workspace/notifications/client'
import {
  createNotificationDisplay,
  installClientApp,
  installDesktopPort,
  installE2eHarness,
  openFolder,
  openUrl,
  runNotificationAction,
  selectWorkspace,
  startClientUi,
  useUIStore,
} from '../ui/app'
import { createUiStateStore, installUiState, TELEMETRY_NOTICE_VERSION } from '../ui/kernel/state'
import { joinRunning, machineOf, stoppingWorkspaces, THIS_MACHINE, type MachineList } from '@client/machines'
import { installEditorSettings } from '../ui/panels/editor'
import { installTerminalViewSettings } from '../ui/panels/terminal'
import { MAIN_WINDOW } from '@workspace/document/contract'
import { RUNTIME_BUILD } from '@runtime/daemon/contract'
import type { BrowserPageBridge } from '@services/browser/contract'
import type { BootSnapshot, DesktopApi, DesktopAppInfo } from '../contract'
import { createDesktopClientUi } from './clientUi'
import { createDesktopPort } from './desktopPort'
import { createDragShell } from './drag'
import { quitBlockers } from './quitBlockers'
import { registerDesktopRenderer } from './registrations'
import { createScreenshotPort } from './screenshots'
import { createDesktopShellTransports, serveLoopbackRequests } from './transports'
import { installWebviewHosts, prepareWebviewPartitions, type WebviewPartitions } from './webviews'
import { attachDetachedWindow, createWindowsPort } from './windows'
import { MACHINE_CAPABILITIES, WORKSPACE_CAPABILITIES } from '@panels/capabilities'

const log = createLogger('renderer')

type DesktopWindow =
  | { kind: 'main' }
  | { kind: 'detached'; workspaceId: string; windowId: string }

export interface DesktopClient {
  api: DesktopApi
  info: DesktopAppInfo
  window: DesktopWindow
  settings: ClientSettingsStore
  connections: Connections
  machines: MachineList
  partitions: WebviewPartitions
  dispose(): void
}

export interface BootOptions {
  /** `window.cateBrowserPage` in the app. */
  pageBridge?: BrowserPageBridge
  /** Defaults to the electron-log renderer sink. */
  logSink?: LogSink
  /** Crash reporting; Sentry in the app. */
  reportError?: (error: unknown, context?: Record<string, unknown>) => void
}

function windowOf(info: DesktopAppInfo): DesktopWindow {
  const { kind, workspaceId, windowId } = info.window
  return kind === 'detached' && workspaceId && windowId ? { kind, workspaceId, windowId } : { kind: 'main' }
}

export async function bootDesktopClient(api: DesktopApi, options: BootOptions = {}): Promise<DesktopClient> {
  const stops: (() => void)[] = []

  // Logging, then the device: settings, appearance, shortcuts, crash reports.
  installLogSink(options.logSink ?? createElectronRendererSink())
  const info = await api.app.info()
  const window = windowOf(info)
  log.info('Renderer starting (window %s)', window.kind)
  const device = api.device

  const settings = createClientSettingsStore(device, clientSettingsTable)
  await settings.load()
  installClientSettings(settings)
  installLinkSettings(settings)

  installAppearanceHost({
    themeSettings: () => ({
      customThemes: settings.get('customThemes'),
      systemDarkThemeId: settings.get('systemDarkThemeId'),
      systemLightThemeId: settings.get('systemLightThemeId'),
    }),
    // Main keeps the theme boot cache in boot.json from these same settings.
    setUiScale: (scale) => api.window.setZoomFactor(scale),
  })
  applyTheme(settings.get('activeThemeId'))
  applyUiScale(settings.get('uiScale'))
  stops.push(settings.subscribe((_values, patch) => {
    if ('activeThemeId' in patch || 'customThemes' in patch || 'systemDarkThemeId' in patch || 'systemLightThemeId' in patch) {
      applyTheme(settings.get('activeThemeId'))
    }
    if ('uiScale' in patch) applyUiScale(settings.get('uiScale'))
  }))
  installShortcutRegistry(createShortcutRegistry(settings))
  if (options.reportError) {
    const report = options.reportError
    installErrorReporter((error, context) => report(error, context))
  }

  // The client core: identity, connections, documents, sessions, page
  // operations, the machine list.
  const transports = createDesktopShellTransports(api)
  const core = await startClientCore({
    device: info.device,
    features: info.features,
    deviceStore: device,
    windowId: window.kind === 'detached' ? window.windowId : MAIN_WINDOW,
    transports,
    version: info.version,
    build: RUNTIME_BUILD,
    panels: PANEL_DEFINITIONS,
    capabilities: { machine: MACHINE_CAPABILITIES, workspace: WORKSPACE_CAPABILITIES },
    onSurfaceRequest: () => api.window.keepDrawing(),
  })
  const { identity, connections, machines, runtimeUpdates } = core
  stops.push(api.app.onAttention(setClientAttentive))
  // Input in this window tells the runtimes the client is in use.
  const active = () => noteClientActivity()
  const inputs = ['keydown', 'pointerdown', 'wheel'] as const
  for (const type of inputs) globalThis.addEventListener(type, active, { capture: true, passive: true })
  stops.push(() => { for (const type of inputs) globalThis.removeEventListener(type, active, { capture: true }) })
  const partitions = prepareWebviewPartitions(api, connections)
  stops.push(() => partitions.dispose())
  stops.push(serveLoopbackRequests((partition) => {
    const workspaceId = partitions.workspaceOf(partition)
    return workspaceId ? connections.get(workspaceId)?.machine : undefined
  }, api))

  installClientApp({ machines, connections, runtimeUpdates, version: info.version, pair: transports.pair, setup: api.machines })
  // Quitting asks what would stop, then leaves every machine on purpose.
  stops.push(api.app.onQuitPrepare(() => stoppingWorkspaces(machines, connections)))
  stops.push(api.app.onQuitLeave(() => connections.leaveAll()))
  // Main's questions (quitting, manual updates) are in-app messages.
  stops.push(api.app.onShowMessage((request) => showMessage(request)))
  // A connection may be dead without knowing it after sleep or a network change.
  const checkConnections = () => connections.checkAll()
  globalThis.addEventListener('online', checkConnections)
  stops.push(() => globalThis.removeEventListener('online', checkConnections), watchForWake(checkConnections))
  installDesktopPort(createDesktopPort(api, info))
  const uiState = createUiStateStore(device)
  await uiState.load()
  // The first-run notice and the onboarding tour would cover what e2e specs
  // drive; each e2e launch is a fresh userData, so mark both as seen.
  if (info.e2e) {
    if (uiState.getSnapshot().telemetryNoticeAcknowledgedVersion < TELEMETRY_NOTICE_VERSION) {
      uiState.set('telemetryNoticeAcknowledgedVersion', TELEMETRY_NOTICE_VERSION)
    }
    if (!uiState.getSnapshot().onboardingCompleted) uiState.set('onboardingCompleted', true)
  }
  installUiState(uiState)
  installClientUi(createDesktopClientUi(api, info.features))
  stops.push(startClientUi())

  // Notifications: OS notifications.
  const display = createNotificationDisplay({ settings })
  stops.push(
    attachNotifications(connections, (workspaceId, event) => display.show(workspaceId, event)),
    onAgentsWorking(connections, (workspaceId, panelId) => display.cancel(workspaceId, panelId)),
    () => display.dispose(),
  )
  stops.push(api.os.onNotificationAction((action) => {
    if (action && typeof action === 'object') runNotificationAction(action as NotificationAction)
  }))

  // Panels, their views and settings, and everything registered into slots.
  stops.push(registerDesktopRenderer(api))
  installTerminalViewSettings(settings)
  installEditorSettings(settings)

  // Canvas.
  installCanvasSettings({ client: settings, workspace: (workspaceId) => machineSettingsFor(machineOf(workspaceId)) })
  stops.push(installCanvasRelationHost())
  installCanvasBackgroundPort({
    pickImage: () => api.dialogs.pickCanvasBackground(),
    readImage: (path) => api.dialogs.readCanvasBackground(path),
  })
  if (identity.features.has('screenCapture')) installScreenshotPort(createScreenshotPort(api))

  // Drags across windows, and detached windows.
  const dragShell = createDragShell(api, () => settings.get('snapToGrid'))
  stops.push(installDragShell(dragShell))
  stops.push(installGestureLockWatchdog())
  if (dragShell.crossWindow) stops.push(setupCrossWindowDrops(dragShell.crossWindow, () => domDropEnvironment(canOpenWindow)))
  stops.push(installWindowReveal())
  if (identity.features.has('windows')) {
    const port = createWindowsPort(api)
    installWindowsPort(port)
    if (window.kind === 'main') {
      stops.push(eachConnection(connections, (connection) => {
        let stopSync: (() => void) | undefined
        const sync = () => {
          if (!stopSync && documentStoreFor(connection.workspaceId)) {
            stopSync = syncDetachedWindows(connection.workspaceId, port)
          }
        }
        const off = connection.subscribe(sync)
        sync()
        return () => { off(); stopSync?.() }
      }))
    }
  }

  // Webviews: partitions before any guest mounts.
  const bridge = options.pageBridge
  stops.push(installWebviewHosts(partitions, bridge))

  quitBlockers.install((labels) => api.app.setQuitBlockers(labels))
  if (info.e2e) stops.push(installE2eHarness({ canvas: createCanvasE2E() }))

  if (window.kind === 'detached') {
    await machines.open(window.workspaceId).catch((err: unknown) => log.warn('detached window: %s', err))
    useUIStore.getState().setSelectedWorkspace(window.workspaceId)
    stops.push(attachDetachedWindow(api, window.workspaceId, window.windowId))
  } else {
    await restoreLastWorkspace(api)
    machines.start()
    stops.push(joinRunning({ machines, connections }, THIS_MACHINE))
    stops.push(rememberSelectedWorkspace(api))
    // Paths opened with the app (Finder, dock, argv) open as local workspaces.
    stops.push(api.app.onOpenPath((path) => { void openFolder(THIS_MACHINE, path) }))
    stops.push(api.app.onOpenUrl(openUrl))
    api.app.openRequestsReady()
  }

  return {
    api,
    info,
    window,
    settings,
    connections,
    machines,
    partitions,
    dispose() {
      for (const stop of stops.splice(0).reverse()) {
        try { stop() } catch { /* keep disposing */ }
      }
      core.dispose()
      uiState.dispose()
      settings.dispose()
    },
  }
}

async function restoreLastWorkspace(api: DesktopApi): Promise<void> {
  const boot = (await api.device.get('boot').catch(() => null)) as BootSnapshot | null
  const last = boot?.lastWorkspace
  if (last) void selectWorkspace(last)
}

function rememberSelectedWorkspace(api: DesktopApi): () => void {
  let last = useUIStore.getState().selectedWorkspaceId
  return useUIStore.subscribe((state) => {
    if (state.selectedWorkspaceId === last) return
    last = state.selectedWorkspaceId
    const shown = last
    // None shown (the welcome screen): the next launch starts there too.
    void (async () => {
      const { lastWorkspace: _previous, ...boot } = ((await api.device.get('boot').catch(() => null)) ?? {}) as BootSnapshot
      await api.device.set('boot', shown ? { ...boot, lastWorkspace: shown } : boot)
    })().catch(() => {})
  })
}

declare const __SENTRY_DSN__: string

/** Sentry in the renderer rides main's instance over IPC. Main starts it only
 *  when the build carries a DSN, so without one this stays off. */
export function initRendererSentry(): (error: unknown, context?: Record<string, unknown>) => void {
  const dsn = typeof __SENTRY_DSN__ === 'string' ? __SENTRY_DSN__ : ''
  if (!dsn) return () => {}
  try { Sentry.init({}) } catch { /* reporting never blocks the app */ }
  return (error, context) => {
    try { Sentry.captureException(error, context ? { extra: context } : undefined) } catch { /* best effort */ }
  }
}
