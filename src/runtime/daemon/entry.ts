// The daemon's composition root: the one file that imports every module's
// runtime side, builds the services with their deps and registers their
// capabilities on the rpc server (conventions "Runtime
// module pattern").
//
// The workspace, service and panel modules are built in
// `compose/workspace.ts`; this file owns the daemon around them.

import { promises as fs } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { createLogger, type Logger } from '@kernel/log/contract'
import { createLifecycleBus, type LifecycleBus } from '@kernel/lifecycle/runtime'
import { removeStrayTemporaries } from '@kernel/state/node'
import { RpcError } from '@kernel/rpc/contract'
import { RpcServer } from '@kernel/rpc/runtime'
import { settingsCapability } from '@kernel/settings/contract'
import { createSettingsHandlers, createWorkspaceSettingsStore, settingsCapabilityImpl } from '@kernel/settings/runtime'
import { workspaceSettingsTable } from '@panels/settings'
import { RUNTIME_STOP_DEADLINE_MS, runtimeIdFromCanonicalRoot, type RuntimeEndpoints } from '@runtime/data/contract'
import { canonicalRoot, cateHome, ensureLocalEndpoint, socketAnswers, workspaceDataDir } from '@runtime/data/node'
import {
  acquireRuntimeSocket,
  ensureDataDir,
  ensureRuntimeKeyPair,
  overlappingRuntime,
  openSecretsFile,
  writeRuntimeInfo,
  type DataPaths,
} from '@runtime/data/runtime'
import { DEFAULT_CATE_CONNECT_URL } from '@runtime/connect/contract'
import { connectWebSocketFactory } from '@runtime/connect/node'
import { pairingCapability } from '@runtime/pairing/contract'
import { openDevicesFile, PairingService, pairingCapabilityImpl } from '@runtime/pairing/runtime'
import { powerCapability } from '@runtime/power/contract'
import { createLid, createPowerService, machineSleeps, powerCapabilityImpl } from '@runtime/power/runtime'
import { pushCapability } from '@runtime/push/contract'
import { createPushService, openPushFile, pushCapabilityImpl } from '@runtime/push/runtime'
import { fingerprint, hexToBytes, networkIdOf } from '@runtime/security/contract'
import { pairingEndpoints, type PeerConnectionFactory, type WebSocketFactory } from '@runtime/transports/contract'
import { loadNodePeerConnection, sameNetworkProblem } from '@runtime/transports/node'
import { createNetworkPeers, serveLocal, type SameNetworkOptions } from '@runtime/transports/runtime'
import { tunnelCapability } from '@runtime/tunnel/contract'
import { tunnelCapabilityImpl } from '@runtime/tunnel/runtime'
import type { PanelRuntime } from '@panels/runtime'
import { applyLoginEnv } from '@services/terminal/runtime'
import { installDirFromExecPath, RUNTIME_BUILD, RUNTIME_VERSION, runtimeCapability, type NestedRefusal } from './contract'
import { composeWorkspace, type Workspace } from './compose/workspace'
import { ensureRuntimeInstalled } from './node'
import {
  createBusyRegistry,
  createKeepRunning,
  createLifetime,
  createNetworkAccess,
  createPerfSampler,
  runtimeCapabilityImpl,
  type BusyRegistry,
  type NetworkAccess,
} from './runtime'

type StopReason =
  | { kind: 'signal' | 'stop' | 'idle' }
  | { kind: 'update'; version: string; installDir: string }

export interface ServeOptions {
  root: string
  /** The user's home; `.cate/` lives under it. Default `os.homedir()`. */
  home?: string
  version?: string
  /** The install this daemon runs from. Default: derived from its Node. */
  installDir?: string
  lifecycle?: LifecycleBus
  log?: Logger
  lifetime?: { graceMs?: number; pollMs?: number }
  /** For `runtime.update` downloads. */
  fetch?: typeof fetch
  /** Same-network listener overrides (tests bind to loopback, skip mDNS). */
  lan?: Pick<SameNetworkOptions, 'host' | 'port' | 'advertise' | 'addresses'>
  /** Cate Connect; default `CATE_CONNECT_URL` or the public service. */
  connect?: { url?: string; webSocket?: WebSocketFactory; peerConnection?: () => Promise<PeerConnectionFactory> }
  /** Panel types; default every panel in `@panels/runtime`. */
  panels?: readonly PanelRuntime[]
  /** Runs once the socket is bound and before anything is spawned (the
   *  daemon's login shell environment, `prepareDaemonProcess`). Clients
   *  connect meanwhile and are served after it. */
  prepareProcess?: () => Promise<void>
  /** Test seam: runs before the workspace restores. */
  beforeStart?: () => Promise<void>
}

export interface Daemon {
  readonly runtimeId: string
  /** The id on the network, from the runtime key (`networkIdOf`). */
  readonly networkId: string
  readonly root: string
  readonly paths: DataPaths
  readonly endpoint: string
  readonly rpc: RpcServer
  readonly busy: BusyRegistry
  readonly pairing: PairingService
  readonly network: NetworkAccess
  readonly workspace: Workspace
  stop(reason: StopReason): Promise<void>
  /** Resolves once the runtime has stopped and released its socket, or
   *  after RUNTIME_STOP_DEADLINE_MS when its shutdown is stuck. */
  readonly stopped: Promise<StopReason>
}

export type ServeResult =
  | { kind: 'serving'; daemon: Daemon }
  /** Another daemon holds this workspace's socket. */
  | { kind: 'running'; runtimeId: string; endpoint: string }
  /** A live runtime's root contains this one or lies inside it. The socket
   *  refuses every client with `message` until `closed` resolves. */
  | { kind: 'nested'; message: string; closed: Promise<void> }

/** How long a nested runtime stays up to tell clients why it refuses them;
 *  it goes sooner once the runtime it overlaps has stopped, so the next dial
 *  starts one that serves. */
const NESTED_REFUSAL_MS = 10_000
const NESTED_RECHECK_MS = 300

/** This machine as people know it, for paired devices. */
const machineName = (): string => os.hostname().replace(/\.local$/, '')

/** Once per daemon process, before serving: PTYs inherit the login shell's
 *  environment. */
export async function prepareDaemonProcess(): Promise<void> {
  await applyLoginEnv()
}

export async function serveWorkspace(options: ServeOptions): Promise<ServeResult> {
  const home = options.home ?? os.homedir()
  const version = options.version ?? RUNTIME_VERSION
  const lifecycle = options.lifecycle ?? createLifecycleBus()
  const log = options.log ?? createLogger('daemon')
  const installDir = options.installDir ?? installDirFromExecPath(process.execPath, process.platform)

  const root = await canonicalRoot(options.root)
  const runtimeId = runtimeIdFromCanonicalRoot(root)
  const paths = await ensureDataDir(workspaceDataDir(runtimeId, home))

  const lock = await acquireRuntimeSocket(paths.dir, runtimeId)
  if (lock.kind === 'running') return { kind: 'running', runtimeId, endpoint: lock.endpoint }
  const endpoint = lock.endpoint
  // The one place nesting is blocked: every client starts a workspace here.
  const overlapping = await overlappingRuntime(root, home)
  if (overlapping) {
    const message = overlapping.root.length < root.length
      ? `${root} is inside the workspace ${overlapping.root}, which is already running. Open that workspace instead, or stop its runtime and try again.`
      : `${root} contains the workspace ${overlapping.root}, which is already running. Stop its runtime, then try again.`
    const data: NestedRefusal = { nested: { root: overlapping.root, inside: overlapping.root.length < root.length } }
    const refusing = serveLocal(lock.server, new RpcServer({
      version,
      build: RUNTIME_BUILD,
      lifecycle,
      acceptHello: () => { throw new RpcError('rejected', message, data) },
    }), lock.server.takeEarly())
    refusing.open()
    const closed = new Promise<void>((resolve) => {
      let done = false
      const close = () => {
        if (done) return
        done = true
        clearTimeout(timer)
        clearInterval(recheck)
        void refusing.close().then(resolve)
      }
      const timer = setTimeout(close, NESTED_REFUSAL_MS)
      const recheck = setInterval(() => {
        void socketAnswers(overlapping.endpoint, NESTED_RECHECK_MS).then((alive) => { if (!alive) close() })
      }, NESTED_RECHECK_MS)
    })
    return { kind: 'nested', message, closed }
  }
  // This daemon is the data dir's only writer now: temporary files there are
  // what a forced exit left behind.
  await removeStrayTemporaries([paths.dir, paths.sessions, paths.buffers])
  // A too-long data dir is reached through a /tmp symlink (data/node); keep it
  // there for the CLI's CATE_SOCKET even if a tmp cleaner removes it.
  const relink = setInterval(() => {
    ensureLocalEndpoint(paths.dir, runtimeId).catch((err: Error) => log.warn('socket link: %s', err.message))
  }, 60 * 60_000)
  relink.unref()
  let workspace: Workspace | undefined
  const rpc = new RpcServer({ version, build: RUNTIME_BUILD, lifecycle, acceptHello: (hello) => workspace?.acceptHello(hello) })
  // `pairing` exists by the time `listener.open()` serves the first hello.
  const listener = serveLocal(lock.server, rpc, lock.server.takeEarly())
  const writeInfo = (remote: Omit<RuntimeEndpoints, 'local'> = {}) => writeRuntimeInfo(paths.dir, {
    runtimeId,
    root,
    pid: process.pid,
    version,
    ...(RUNTIME_BUILD ? { build: RUNTIME_BUILD } : {}),
    endpoints: { local: endpoint, ...remote },
  })
  // Written now, not once the workspace has restored: nesting checks and
  // install pruning read it to see this runtime while it starts.
  await writeInfo()
  await options.prepareProcess?.()

  const secrets = openSecretsFile(paths.dir)
  const keys = await ensureRuntimeKeyPair(secrets)
  // Paired devices, Cate Connect and mDNS know the runtime by the id its key
  // derives; the path's runtimeId names only its data dir and socket.
  const networkId = networkIdOf(keys.publicKey)
  const settings = createWorkspaceSettingsStore({ dataDir: paths.dir, table: workspaceSettingsTable })

  const busy = createBusyRegistry()
  const perf = createPerfSampler()

  const devicesFile = openDevicesFile(paths.dir)
  const pairing = new PairingService({
    runtimePublicKey: keys.publicKey,
    store: devicesFile,
    addresses: () => network.addresses(),
    sameNetworkProblem: () => sameNetworkProblem(),
  })
  // Every client is a device of the workspace, whatever carried it in, and
  // removing a device drops all its connections.
  const offDeviceConnected = lifecycle.onClientConnected((client) => pairing.connected(client.device))
  const offDeviceRevoked = pairing.onRevoked((publicKey) => {
    rpc.disconnect((connection) => connection.client?.device.publicKey === publicKey, 'device removed')
  })

  const ws = composeWorkspace({
    root,
    runtimeId,
    paths,
    endpoint,
    installDir,
    rpc,
    lifecycle,
    settings,
    secrets,
    busy,
    log,
    countPerf: (name) => perf.count(name),
    ...(options.panels ? { panels: options.panels } : {}),
  })
  workspace = ws

  const keepRunning = createKeepRunning({
    triggers: () => settings.get('keepRunningWhile'),
    work: busy,
    clients: () => ws.presence.clients(),
  })
  const power = createPowerService({
    busy: keepRunning,
    screen: () => settings.get('keepScreenOn'),
    lid: (changed) => createLid({ changed }),
    onError: (err) => log.warn('keep-awake helper failed: %s', err.message),
  })
  const offPowerSettings = settings.subscribe(() => power.refresh())

  // Agent notifications reach paired devices through Cate Connect while
  // they are away; an unpaired device stops getting them.
  const pushFile = openPushFile(paths.dir)
  const push = createPushService({
    runtimeId: networkId,
    workspace: path.basename(root),
    store: pushFile,
    sender: () => network.registration(),
    log: log.child('push'),
  })
  const offPushEvents = ws.notifications.subscribe((event) => {
    push.notify(event).catch((err: Error) => log.warn('push failed: %s', err.message))
  })
  const offPushRevoked = pairing.onRevoked((publicKey) => push.forgetDevice(fingerprint(hexToBytes(publicKey))))

  // Devices that said they are leaving (`runtime.leave`), until they connect
  // again; whether the last client to go was one of them (lifetime).
  const leaving = new Set<string>()
  let leftOnPurpose = false
  const offLeavingGone = lifecycle.onClientGone((client) => { leftOnPurpose = leaving.has(client.device.publicKey) })
  const offLeavingBack = lifecycle.onClientConnected((client) => {
    leaving.delete(client.device.publicKey)
    leftOnPurpose = false
  })

  let resolveStopped!: (reason: StopReason) => void
  const stopped = new Promise<StopReason>((resolve) => { resolveStopped = resolve })
  let stopping: Promise<void> | null = null


  const stoppingListeners = new Set<(reason: StopReason['kind']) => void>()
  const stop = (reason: StopReason): Promise<void> => {
    stopping ??= (async () => {
      log.info('stopping (%s)', reason.kind)
      // The socket closes early: a stuck step below would leave a process
      // that serves nobody but still holds the workspace's files. The
      // process exits once `stopped` resolves (main.ts).
      const deadline = setTimeout(() => {
        log.warn('stop did not finish within %d ms; exiting anyway', RUNTIME_STOP_DEADLINE_MS)
        resolveStopped(reason)
      }, RUNTIME_STOP_DEADLINE_MS)
      deadline.unref()
      // State files first: the deadline must not cut off a pairing or a
      // setting made just before the stop. They are written again below.
      settings.flushSync()
      devicesFile.flushSync()
      pushFile.flushSync()
      secrets.flushSync()
      await ws.document.flush().catch((err: Error) => log.warn('could not write document.json: %s', err.message))
      // Clients learn why before their connections close.
      for (const listener of [...stoppingListeners]) listener(reason.kind)
      if (stoppingListeners.size > 0) await new Promise((resolve) => setTimeout(resolve, 50))
      lifetime.dispose()
      clearInterval(relink)
      // Stop accepting, then sessions and modules, then state files.
      await network.dispose()
      rpc.close()
      await listener.close()
      await lifecycle.emitShutdown(reason.kind)
      await ws.shutdown()
      offPowerSettings()
      power.dispose()
      offPushEvents()
      offPushRevoked()
      offDeviceConnected()
      offDeviceRevoked()
      offLeavingGone()
      offLeavingBack()
      await removeSocket(endpoint)
      settings.dispose()
      devicesFile.dispose()
      pushFile.dispose()
      secrets.dispose()
      clearTimeout(deadline)
      resolveStopped(reason)
    })()
    return stopping
  }

  rpc.register(runtimeCapability, runtimeCapabilityImpl({
    runtimeId,
    root,
    machineName: machineName(),
    machineSleeps: machineSleeps(),
    version,
    rpc,
    perf,
    endpoints: () => {
      const mode = settings.get('runtimeNetwork')
      return mode === 'off' ? [] : pairingEndpoints(network.addresses(), mode)
    },
    busy: busy.busy,
    stop: () => void stop({ kind: 'stop' }),
    whenLeft: (device) => {
      const others = rpc.connections().filter((c) => c.client !== null && c.client.device.publicKey !== device)
      return {
        stops: others.length === 0 && !keepRunning(device) && !power.state().requested,
        otherDevices: [...new Set(others.map((c) => c.client!.device.name).filter(Boolean))],
        work: busy.list(),
      }
    },
    leave: (device) => { leaving.add(device) },
    onStopping(listener) {
      stoppingListeners.add(listener)
      return () => { stoppingListeners.delete(listener) }
    },
    async prepareUpdate(next, onProgress) {
      const dir = await ensureRuntimeInstalled({ ...next, cateHome: cateHome(home), fetch: options.fetch, onProgress })
      return () => { setTimeout(() => void stop({ kind: 'update', version: next.build ?? next.version, installDir: dir }), 20) }
    },
  }))
  rpc.register(settingsCapability, settingsCapabilityImpl(createSettingsHandlers(settings)))
  rpc.register(pairingCapability, pairingCapabilityImpl(pairing))
  rpc.register(tunnelCapability, tunnelCapabilityImpl())
  rpc.register(powerCapability, powerCapabilityImpl(power))
  rpc.register(pushCapability, pushCapabilityImpl(push))

  const clients = () => rpc.connections().filter((c) => c.client !== null).length
  const lifetime = createLifetime({
    leftOnPurpose: () => leftOnPurpose,
    held: () => keepRunning() || power.state().requested,
    onSettingsChanged: (cb) => settings.subscribe(() => cb()),
    clients,
    // The rpc server announces a gone client before dropping its connection,
    // so count once it is gone.
    onClientsChanged: (cb) => {
      const later = () => { setTimeout(cb, 0) }
      const offConnected = lifecycle.onClientConnected(later)
      const offGone = lifecycle.onClientGone(later)
      return () => { offConnected(); offGone() }
    },
    stop: () => void stop({ kind: 'idle' }),
    ...options.lifetime,
  })

  const network = createNetworkAccess({
    runtimeKeys: keys,
    peers: createNetworkPeers({ rpc, runtimeKeys: keys, pairing, log: log.child('network') }),
    mode: () => settings.get('runtimeNetwork'),
    subscribe: (cb) => settings.subscribe(() => cb()),
    sameNetwork: options.lan,
    connect: {
      url: options.connect?.url ?? process.env.CATE_CONNECT_URL ?? DEFAULT_CATE_CONNECT_URL,
      webSocket: options.connect?.webSocket ?? connectWebSocketFactory,
      peerConnection: options.connect?.peerConnection ?? loadNodePeerConnection,
    },
    onEndpointsChanged: () => {
      writeInfo(network.endpoints()).catch((err: Error) => log.warn('could not write runtime.json: %s', err.message))
    },
    log: log.child('network'),
  })
  await options.beforeStart?.()
  await ws.start()
  await network.open()
  await writeInfo(network.endpoints())
  listener.open()
  log.info('serving %s as %s on %s', root, runtimeId, endpoint)

  return {
    kind: 'serving',
    daemon: { runtimeId, networkId, root, paths, endpoint, rpc, busy, pairing, network, workspace: ws, stop, stopped },
  }
}

async function removeSocket(endpoint: string): Promise<void> {
  if (process.platform === 'win32') return
  try {
    if ((await fs.lstat(endpoint)).isSocket()) await fs.rm(endpoint, { force: true })
  } catch { /* already gone */ }
}
