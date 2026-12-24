// Desktop shell main process entry: windows, menus, native
// dialogs, the updater, analytics and crash reporting, the device files, the
// raw sockets for the client's transports, the loopback web proxies, the
// webview host and the client feature declaration. No workspace work runs
// here; that is the runtime's, reached by the renderer's connections.

import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { app, BrowserWindow, nativeTheme, net, session, shell } from 'electron'
import { autoUpdater as electronUpdater } from 'electron-updater'
import { localRootOf } from '@client/workspaces'
import { createLogger, installLogSink } from '@kernel/log/contract'
import { createJsonStateFile } from '@kernel/state/node'
import { createElectronMainSink } from '@kernel/log/desktop/main'
import { clientSettingsTable, type ClientSettings } from '../settings'
import { machineKey, RUNTIME_BUILD, RUNTIME_VERSION } from '@runtime/daemon/contract'
import { createMachineProvisioner, listLocalRuntimes, listSshHosts, listWslDistros, startAskpass, startLocalRuntime, type AskpassServer } from '@runtime/daemon/desktop'
import { isRuntimeInstalled } from '@runtime/daemon/node'
import { KNOWN_RUNTIMES_DOCUMENT } from '@runtime/pairing/client'
import { createBrowserDesktop, flushPersistentSessions, installPersistentSessionTracking } from '@services/browser/desktop'
import { CANVAS_BACKGROUNDS_DIR, DESKTOP_CHANNELS as C, desktopClientFeatures, PRIVATE_DEVICE_FILES, type UpdateStatus } from '../contract'
import { ANALYTICS_ENDPOINT, createAnalytics, type CommonContext } from './analytics/analytics'
import { registerAppIpc } from './appIpc'
import { registerCapture } from './capture'
import { createDeviceFiles } from './deviceFiles'
import { deviceStoreOf, registerDeviceIpc } from './deviceIpc'
import { configureUserData, featureFlags, IS_E2E, revealWindow } from './env'
import { createQuitController } from './lifecycle'
import { createAppMenu } from './menu'
import { registerNatives } from './natives'
import { createCanvasBackgrounds } from './canvasBackgrounds'
import { createOpenRequests } from './openRequests'
import { startPerfMonitor } from './perf'
import { captureException, captureMessage, flushSentry, initSentry } from './sentry'
import { installThemeBootCache } from './themeBoot'
import { createTransportHost } from './transportHost'
import { createLocalRuntimeStarter } from './localRuntimes'
import { registerTransportIpc } from './transportIpc'
import { canSelfUpdate, createAutoUpdater } from './updater/autoUpdater'
import { installBundledRuntime, machineRuntimeTarball } from './updater/runtimeInstall'
import { createMachinePrompts, registerMachineIpc } from './machineIpc'
import { createInstallProgress } from './installProgress'
import { DEFAULT_UPDATE_RECORD, normalizeUpdateRecord } from './updater/updateState'
import { createWebPartitions } from './webPartitions'
import { appCsp, installDevServerCsp, installWebSecurity } from './webSecurity'
import { registerAppScheme, serveAppScheme } from './appProtocol'
import { createWindowFactory, shellPaths } from './windowFactory'
import { WindowRegistry } from './windowRegistry'

installLogSink(createElectronMainSink({ dev: !app.isPackaged }))
const log = createLogger('main')

app.setName('Cate')
// Windows toasts key their click events off the install shortcut's id.
if (process.platform === 'win32') app.setAppUserModelId('com.cate.app')

const userData = configureUserData()
// Protocol launches on Windows/Linux arrive in a second process. Keep one
// shell per device store and forward those URLs to its existing window.
if (process.platform !== 'darwin' && !IS_E2E && !app.requestSingleInstanceLock()) app.exit(0)
const device = createDeviceFiles(userData)
const settings = (): ClientSettings => clientSettingsTable.normalize(device.get('settings'))

// Command-line switches must be set before ready; applies after a restart.
// Profiles can compare the app defaults with Chromium's graphics defaults.
const profileStockGraphics = IS_E2E && process.env.CATE_E2E_STOCK_WEBVIEW_GRAPHICS === '1'
if (settings().disableGpuRasterization) app.commandLine.appendSwitch('disable-gpu-rasterization')
if (process.platform === 'darwin' && process.arch === 'arm64' && !profileStockGraphics) {
  // Start compiling Graphite pipelines before the first cold navigation needs them.
  app.commandLine.appendSwitch('enable-skia-graphite-precompilation')
}
app.commandLine.appendSwitch('disable-features', [
  app.commandLine.getSwitchValue('disable-features'),
  // A window hidden for 5 minutes would run its timers once a minute, which
  // `watchForWake` takes for the machine having slept.
  'IntensiveWakeUpThrottling',
  // Composite into one output surface on macOS. Passing each canvas layer to
  // CoreAnimation separately can block the first pan on Metal scheduling waits.
  ...(process.platform === 'darwin' ? ['CoreAnimationRenderer'] : []),
].filter(Boolean).join(','))
// Keep canvas frames moving while a webview is busy. Chromium otherwise waits
// up to four frames for a child surface; reuse its last frame immediately.
if (!app.commandLine.hasSwitch('deadline-to-synchronize-surfaces')) {
  app.commandLine.appendSwitch('deadline-to-synchronize-surfaces', '0')
}

const context = (): CommonContext => ({
  install_id: device.installId(),
  app_version: app.getVersion(),
  platform: process.platform,
  arch: process.arch,
  electron_version: process.versions.electron,
  node_version: process.versions.node,
  chrome_version: process.versions.chrome,
  locale: app.getLocale(),
  is_packaged: app.isPackaged,
  os_release: os.release(),
})

const registry = new WindowRegistry<BrowserWindow>()
// Renderers tell their runtimes whether anyone is looking; background work
// (terminal process scans) backs off while the app has no focus.
app.on('browser-window-focus', () => registry.broadcast(C.appAttention, [true]))
app.on('browser-window-blur', () => registry.broadcast(C.appAttention, [false]))

const analytics = createAnalytics({
  dir: userData,
  enabled: app.isPackaged,
  context,
  installIdPreexisted: () => device.installIdPreexisted(),
  post: (body) => new Promise((resolve) => {
    try {
      const request = net.request({ method: 'POST', url: ANALYTICS_ENDPOINT })
      request.setHeader('Content-Type', 'application/json')
      request.setHeader('User-Agent', `Cate/${app.getVersion()}`)
      request.on('response', (response) => {
        response.on('data', () => {})
        response.on('end', () => resolve(!!response.statusCode && response.statusCode >= 200 && response.statusCode < 300))
        response.on('error', () => resolve(false))
      })
      request.on('error', () => resolve(false))
      request.end(body)
    } catch {
      resolve(false)
    }
  }),
})

// `npm run dev:update:<level>`: launch as if just updated from one level below.
const simulate = process.env.CATE_SIMULATE_UPDATE
if (!app.isPackaged && (simulate === 'major' || simulate === 'minor' || simulate === 'patch')) {
  analytics.simulateUpdateFrom(app.getVersion(), simulate)
}

initSentry({ isPackaged: app.isPackaged, version: app.getVersion(), home: app.getPath('home'), context })
// Before ready (code cache), and after Sentry: its own scheme registration
// replaces earlier ones and merges later ones.
registerAppScheme()
installPersistentSessionTracking()

process.on('uncaughtException', (error) => {
  log.error('uncaughtException: %O', error)
  captureException(error)
  void flushSentry().finally(() => process.exit(1))
})
process.on('unhandledRejection', (reason) => {
  log.error('unhandledRejection: %O', reason)
  captureException(reason)
})

const rendererUrl = process.env.ELECTRON_RENDERER_URL
const paths = shellPaths(__dirname)
const guestPreload = path.join(__dirname, '../preload/shellGuest.js')

let started = false
const focusWindow = (win: BrowserWindow) => {
  if (win.isMinimized()) win.restore()
  win.focus()
  // Windows and Linux refuse focus() from the background; a brief always-on-top raises it.
  if (process.platform !== 'darwin') {
    const pinned = win.isAlwaysOnTop()
    win.setAlwaysOnTop(true)
    win.focus()
    if (!pinned) win.setAlwaysOnTop(false)
  }
}

let createMainWindow: () => BrowserWindow = () => { throw new Error('not ready') }
const openRequests = createOpenRequests({
  target: () => {
    const main = registry.activeMain()
    return main ? { contents: main.win.webContents, focus: () => focusWindow(main.win) } : undefined
  },
  createMainWindow: () => { createMainWindow() },
  started: () => started,
  channels: { path: C.openPath, url: C.openUrl },
  focusOnDeliver: !IS_E2E,
})
// Before ready: macOS sends these as early as the launch itself.
app.on('open-file', (event, filePath) => {
  event.preventDefault()
  openRequests.openPath(filePath)
})
app.on('open-url', (event, url) => {
  event.preventDefault()
  openRequests.openUrl(url)
})
app.on('second-instance', (_event, args) => openRequests.openUrlsFromArgs(args))
openRequests.openUrlsFromArgs(process.argv)

// In development the OS must target Electron plus this checkout's entry,
// rather than an installed Cate. Never change OS associations during tests.
if (!IS_E2E) {
  const registered = process.defaultApp && process.argv[1]
    ? app.setAsDefaultProtocolClient('cate', process.execPath, [path.resolve(process.argv[1])])
    : app.setAsDefaultProtocolClient('cate')
  if (!registered) log.warn('Could not register Cate links with the operating system.')
}

// Every runtime install main runs tells the windows how far it is.
const installs = createInstallProgress((event) => registry.broadcast(C.installProgress, [event]))

// This build's runtime installs in the background; a local dial waits for it
// (and retries the install after a failure).
let runtimeInstall: Promise<string> | null = null
const ensureRuntime = (): Promise<string> => {
  if (process.env.CATE_RUNTIME_BUNDLE) return Promise.resolve('')
  runtimeInstall ??= installBundledRuntime({
    isPackaged: app.isPackaged,
    resourcesPath: process.resourcesPath,
    appPath: app.getAppPath(),
    onProgress: (progress) => installs.report('local', progress),
  }).finally(() => installs.report('local', null)).catch((error) => {
    runtimeInstall = null
    log.error('runtime install failed: %O', error)
    throw new Error(`The Cate runtime could not be installed: ${(error as Error).message}`)
  })
  return runtimeInstall
}
void ensureRuntime().catch(() => {})

const e2ePath = IS_E2E ? process.env.CATE_E2E_PATH_PREPEND : undefined
const runtimeEnv = e2ePath ? { ...process.env, PATH: `${e2ePath}${path.delimiter}${process.env.PATH ?? ''}` } : process.env
const localRuntimes = createLocalRuntimeStarter(async (root) => {
  let installDir = await ensureRuntime()
  // Another app's pruning may have removed it since (a checkout and the
  // packaged app on one machine): install again.
  if (installDir && !isRuntimeInstalled(installDir)) {
    runtimeInstall = null
    installDir = await ensureRuntime()
  }
  const bundle = process.env.CATE_RUNTIME_BUNDLE
  return startLocalRuntime({
    root,
    env: runtimeEnv,
    ...(bundle ? { launch: { node: process.env.CATE_RUNTIME_NODE || 'node', bundle } } : { installDir }),
  })
})
// The last workspace's runtime starts now, before Electron is ready: its
// window connects to it as soon as it has loaded.
const lastRoot = localRootOf(device.boot().lastWorkspace ?? '')
if (lastRoot) localRuntimes.prestart(lastRoot)

// "Open settings file" opens the device settings.json in the OS; it exists
// only once something was set, so give it one to open. Created only when
// absent (`wx`); the device store writes it from then on.
const settingsFile = path.join(userData, 'settings.json')
try { fs.writeFileSync(settingsFile, '{}\n', { flag: 'wx' }) } catch { /* exists */ }
const backgrounds = createCanvasBackgrounds(path.join(userData, CANVAS_BACKGROUNDS_DIR))
const partitions = createWebPartitions({
  session: (partition) => session.fromPartition(partition),
  upstream: () => settings().browserProxyUrl || undefined,
})

const quit = createQuitController({
  warnBeforeQuit: () => settings().warnBeforeQuit,
  blockers: () => appIpc?.blockers() ?? [],
  // Nobody answers the quit prompt in e2e: quitting there leaves without asking.
  stopping: async () => (IS_E2E ? [] : appIpc?.quitStopping() ?? []),
  leave: async () => { await appIpc?.quitLeave() },
  showMessage: async (request) => appIpc?.showMessage(request) ?? null,
  beforeExit: async () => {
    device.flushSync()
    await Promise.allSettled([flushPersistentSessions(), partitions.close(), flushSentry()])
  },
})
quit.install()
let appIpc: ReturnType<typeof registerAppIpc> | null = null

app.on('window-all-closed', () => app.quit())

app.whenReady().then(() => {
  log.info('Cate %s (electron %s, %s)', app.getVersion(), process.versions.electron, process.platform)
  if (process.platform === 'darwin') {
    app.setAboutPanelOptions({ applicationName: app.getName(), applicationVersion: app.getVersion(), version: app.getVersion(), copyright: `© ${new Date().getFullYear()} Cate` })
  }
  if (rendererUrl) installDevServerCsp(rendererUrl)
  else serveAppScheme(paths.rendererDir, appCsp(false))
  // This device's key exists from the first launch on (device-key.json, 0600).
  device.deviceKeys()

  const browser = createBrowserDesktop({
    downloadDir: () => app.getPath('downloads'),
    tempDir: () => path.join(app.getPath('temp'), 'cate-browser'),
    passkeys: process.platform === 'darwin',
  })
  const features = desktopClientFeatures(process.platform, { passkeysAvailable: browser.passkeysAvailable })

  app.on('login', (event, _contents, _details, authInfo, callback) => {
    if (!authInfo.isProxy) return
    const credentials = partitions.credentialsFor(authInfo.host, authInfo.port)
    if (!credentials) return
    event.preventDefault()
    callback(credentials.username, credentials.password)
  })
  installWebSecurity({
    guestPreload,
    rendererUrl,
    hardeningDisabled: featureFlags.disableWebviewHardening,
    guestKeys: () => menu.guestKeys(),
    isPreparedPartition: (partition) => partitions.isPrepared(partition),
  })

  const factory = createWindowFactory({
    registry,
    device,
    preload: paths.preload,
    rendererUrl,
    icon: paths.icon,
    quitCommitted: () => quit.committed(),
    requestQuit: () => app.quit(),
    report: captureMessage,
  })
  createMainWindow = () => factory.createMainWindow()

  const updater = createAutoUpdater({
    updater: electronUpdater,
    app,
    state: createJsonStateFile({
      file: path.join(userData, PRIVATE_DEVICE_FILES.updateState),
      defaults: DEFAULT_UPDATE_RECORD,
      normalize: normalizeUpdateRecord,
    }),
    track: (name, props) => { void analytics.send(name, props) },
    broadcast: (status: UpdateStatus) => registry.broadcast(C.updateStatus, [status]),
    showMessage: async (request) => appIpc?.showMessage(request) ?? null,
    openExternal: (url) => { void shell.openExternal(url) },
    canSelfUpdate: () => canSelfUpdate(app),
    betaUpdatesEnabled: () => settings().betaUpdatesEnabled,
    restartForUpdate: (install) => quit.restartForUpdate(install),
    cancelUpdateRestart: () => {
      quit.cancelUpdateRestart()
      void partitions.refresh().catch((error) => log.warn('restoring browser networking after update failure: %O', error))
    },
    devUpdate: process.env.CATE_DEV_UPDATE === '1',
  })

  const menu = createAppMenu({
    registry,
    newMainWindow: () => { revealWindow(factory.createMainWindow()) },
  })

  const machinePrompts = createMachinePrompts(registry)
  // ssh asks for passwords and codes in the app; Windows' OpenSSH cannot
  // share a connection, so there it stays keys and agent only.
  let prompting: AskpassServer | undefined
  if (process.platform !== 'win32') {
    try {
      prompting = startAskpass({
        dir: path.join(os.homedir(), '.cate', 'ssh'),
        node: process.execPath,
        ask: machinePrompts.ask,
        onError: (err) => log.warn('ssh prompts: %s', err.message),
      })
    } catch (err) {
      log.warn('ssh prompts unavailable: %s', (err as Error).message)
    }
  }
  const machines = createMachineProvisioner({
    build: RUNTIME_BUILD,
    version: RUNTIME_VERSION,
    prompting,
    onProgress: (machine, progress) => installs.report(machineKey(machine), progress),
    localTarball: (target) => machineRuntimeTarball({ isPackaged: app.isPackaged, resourcesPath: process.resourcesPath, appPath: app.getAppPath() }, target),
    wslDistros: listWslDistros,
    sshHosts: () => listSshHosts(),
  })
  // Every connection's bytes run in the transport process; main starts and
  // installs runtimes, asks ssh's questions and writes known-runtimes.json.
  const pins = deviceStoreOf(device)
  const transports = createTransportHost({
    entry: path.join(__dirname, 'transportProcess.js'),
    init: () => ({
      deviceKeys: device.deviceKeys(),
      deviceName: os.hostname().replace(/\.local$/, ''),
      ...(RUNTIME_BUILD ? { build: RUNTIME_BUILD } : {}),
      ...(process.env.CATE_CONNECT_URL ? { connectUrl: process.env.CATE_CONNECT_URL } : {}),
      ...(prompting ? { askpass: prompting.paths } : {}),
    }),
    services: {
      startLocal: (root) => localRuntimes.endpoint(root),
      ensureMachineRuntime: async (machine) => { await machines.ensureRuntime(machine, { keep: true }) },
      readKnownRuntimes: () => pins.get(KNOWN_RUNTIMES_DOCUMENT),
      writeKnownRuntimes: (value) => pins.set(KNOWN_RUNTIMES_DOCUMENT, value as never),
      withdrawPrompts: async (owner) => prompting?.withdraw(owner),
    },
  })
  // Something reopens: its connection finds the process running.
  if (device.boot().lastWorkspace) transports.start()

  registerDeviceIpc(device, registry)
  registerNatives({ registry, settingsFile, backgrounds, focusWindow })
  registerCapture(registry)
  registerTransportIpc({ transports, listLocal: () => listLocalRuntimes(), partitions })
  registerMachineIpc(machines, installs)
  const perf = startPerfMonitor(featureFlags.perf())
  appIpc = registerAppIpc({
    registry,
    factory,
    menu,
    updater,
    analytics,
    openRequests,
    focusWindow,
    perf: () => perf.latest(),
    appInfo: () => ({
      version: app.getVersion(),
      platform: process.platform,
      arch: process.arch,
      isPackaged: app.isPackaged,
      e2e: IS_E2E,
      features,
      device: { name: os.hostname().replace(/\.local$/, ''), publicKey: device.devicePublicKey() },
    }),
  })

  installThemeBootCache(device, nativeTheme)
  let previous = settings()
  backgrounds.prune(previous.canvasBackgroundImagePath)
  device.subscribe((name) => {
    if (name !== 'settings') return
    const next = settings()
    if (next.browserProxyUrl !== previous.browserProxyUrl) {
      void partitions.refresh().catch((error: unknown) => log.warn('could not update browser proxy settings: %s', error))
    }
    if (next.betaUpdatesEnabled !== previous.betaUpdatesEnabled) updater.setBetaUpdates(next.betaUpdatesEnabled)
    if (next.canvasBackgroundImagePath !== previous.canvasBackgroundImagePath) backgrounds.prune(next.canvasBackgroundImagePath)
    previous = next
  })

  app.on('activate', () => {
    if (registry.list().length === 0) factory.createMainWindow()
  })

  const main = factory.createMainWindow()
  let ready = false
  const onReady = () => {
    if (ready || main.isDestroyed()) return
    ready = true
    started = true
    openRequests.flush()
    updater.start()
    if (!IS_E2E) analytics.reportLaunch(app.getVersion())
    if (process.env.CATE_SMOKE_TEST === '1') {
      // The preload bridge and a round trip through main.
      void main.webContents.executeJavaScript(`(async () => {
        const desktop = window.cateDesktop
        if (typeof desktop !== 'object') return false
        const info = await desktop.app.info()
        await desktop.device.set('ui-state', { smoke: true })
        const state = await desktop.device.get('ui-state')
        return info.features.includes('webview') && info.device.publicKey.length === 64 && state.smoke === true
      })()`, true).then((ok) => app.exit(ok ? 0 : 1), () => app.exit(1))
    }
  }
  main.once('ready-to-show', onReady)
  main.webContents.once('did-finish-load', onReady)
}).catch((error) => {
  log.error('startup failed: %O', error)
  captureException(error)
})
