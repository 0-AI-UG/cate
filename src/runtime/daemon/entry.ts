// The daemon's composition root. This file builds the machine once: its
// socket, key, settings, paired devices, network access, pushes and power, and
// registers their capabilities on the machine's channel. A workspace is built
// in `compose/workspace.ts` each time one opens (`@runtime/workspaces` decides
// when).

import { promises as fs } from 'node:fs'
import os from 'node:os'
import { createLogger, type Logger } from '@kernel/log/contract'
import { createLifecycleBus } from '@kernel/lifecycle/contract'
import { removeStrayTemporaries } from '@kernel/state/node'
import { RpcError } from '@kernel/rpc/contract'
import { RpcServer } from '@kernel/rpc/runtime'
import { settingsCapability } from '@kernel/settings/contract'
import { createMachineSettingsStore, createSettingsHandlers, settingsCapabilityImpl, type MachineSettingsStore } from '@kernel/settings/runtime'
import { machineSettingsTable, type MachineSettings } from '@panels/settings'
import { RUNTIME_STOP_DEADLINE_MS, type RuntimeEndpoints } from '@runtime/data/contract'
import { cateHome, ensureLocalEndpoint } from '@runtime/data/node'
import {
  acquireRuntimeSocket,
  ensureMachineDir,
  ensureMachineKeyPair,
  openSecretsFile,
  writeRuntimeInfo,
  type MachinePaths,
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
import { createNetworkPeers, serveLocal, type ChannelServer, type SameNetworkOptions } from '@runtime/transports/runtime'
import { tunnelCapability } from '@runtime/tunnel/contract'
import { tunnelCapabilityImpl } from '@runtime/tunnel/runtime'
import { workspacesCapability } from '@runtime/workspaces/contract'
import {
  createLifetime,
  createWorkspaces,
  openWorkspacesFile,
  workspacesCapabilityImpl,
  type LifetimeOptions,
  type Workspaces,
} from '@runtime/workspaces/runtime'
import type { PanelRuntime } from '@panels/runtime'
import { agentClisCapability } from '@services/agents/contract'
import { createMachineAgents, withoutInheritedHookIdentity } from '@services/agents/runtime'
import { applyLoginEnv } from '@services/terminal/runtime'
import { notificationSubject } from '@workspace/notifications/contract'
import { githubCapability } from '@workspace/repository/contract'
import { createGithubAccount, githubCapabilityImpl } from '@workspace/repository/runtime'
import { installDirFromExecPath, RUNTIME_BUILD, RUNTIME_VERSION, runtimeCapability } from './contract'
import { openWorkspace, type Workspace } from './compose/workspace'
import { computerName, ensureRuntimeInstalled } from './node'
import { createNetworkAccess, createPerfSampler, runtimeCapabilityImpl, type NetworkAccess } from './runtime'

type StopReason =
  | { kind: 'signal' | 'stop' | 'idle' }
  | { kind: 'update'; version: string; installDir: string }

export interface ServeOptions {
  /** This user's Cate folder. Default `CATE_HOME` or `~/.cate`. */
  cateHome?: string
  version?: string
  /** The install this daemon runs from. Default: derived from its Node. */
  installDir?: string
  log?: Logger
  lifetime?: LifetimeOptions
  /** Test seam: whether the machine sleeps on its own; default: `machineSleeps`. */
  sleeps?: boolean
  /** How long closing one workspace is waited for. */
  closeDeadlineMs?: number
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
  /** Test seam: runs for each workspace before it restores. */
  beforeStart?: (workspace: Workspace) => Promise<void> | void
}

export interface Daemon {
  /** The machine's id on the network, from its key (`networkIdOf`). */
  readonly machineId: string
  readonly cateHome: string
  readonly paths: MachinePaths
  readonly endpoint: string
  readonly rpc: RpcServer
  readonly settings: MachineSettingsStore<MachineSettings>
  readonly pairing: PairingService
  readonly network: NetworkAccess
  readonly workspaces: Workspaces
  /** The workspace `id` while it is open. */
  workspace(id: string): Workspace | undefined
  stop(reason: StopReason): Promise<void>
  /** Resolves once the runtime has stopped and released its socket, or
   *  after RUNTIME_STOP_DEADLINE_MS when its shutdown is stuck. */
  readonly stopped: Promise<StopReason>
}

export type ServeResult =
  | { kind: 'serving'; daemon: Daemon }
  /** Another daemon serves this Cate home. */
  | { kind: 'running'; endpoint: string }

/** Once per daemon process, before serving: PTYs inherit the login shell's
 *  environment. */
export async function prepareDaemonProcess(): Promise<void> {
  await applyLoginEnv()
}

export async function serveMachine(options: ServeOptions = {}): Promise<ServeResult> {
  const home = options.cateHome ?? cateHome()
  const version = options.version ?? RUNTIME_VERSION
  const log = options.log ?? createLogger('daemon')
  const installDir = options.installDir ?? installDirFromExecPath(process.execPath, process.platform)
  const paths = await ensureMachineDir(home)

  const lock = await acquireRuntimeSocket(home)
  if (lock.kind === 'running') return { kind: 'running', endpoint: lock.endpoint }
  const endpoint = lock.endpoint
  // This daemon is the only writer now: temporary files there are what a
  // forced exit left behind.
  await removeStrayTemporaries([paths.dir])
  // A too-long path is reached through a /tmp symlink (data/node); keep it
  // there for the CLI's CATE_SOCKET even if a tmp cleaner removes it.
  const relink = setInterval(() => {
    ensureLocalEndpoint(home).catch((err: Error) => log.warn('socket link: %s', err.message))
  }, 60 * 60_000)
  relink.unref()

  const lifecycle = createLifecycleBus((err) => log.error('client listener failed: %O', err))
  const rpc = new RpcServer({
    version,
    build: RUNTIME_BUILD,
    lifecycle,
    acceptHello(hello) {
      if (hello.caller) throw new RpcError('rejected', 'A cate token reaches only its own workspace')
    },
  })
  const channels: ChannelServer = {
    machine: (channel) => rpc.serve(channel),
    workspace: (id, channel) => workspaces.serve(id, channel),
  }
  // Clients wait until `listener.open()`, when all of this is set up.
  const listener = serveLocal(lock.server, channels, lock.server.takeEarly())

  const secrets = openSecretsFile(paths.secrets)
  const keys = await ensureMachineKeyPair(secrets)
  const machineId = networkIdOf(keys.publicKey)
  const writeInfo = (remote: Omit<RuntimeEndpoints, 'local'> = {}) => writeRuntimeInfo(home, {
    machineId,
    pid: process.pid,
    version,
    ...(RUNTIME_BUILD ? { build: RUNTIME_BUILD } : {}),
    endpoints: { local: endpoint, ...remote },
  })
  // Written now, not once everything is up: install pruning and the next
  // daemon read it to see this one while it starts.
  await writeInfo()
  await options.prepareProcess?.()

  const settings = createMachineSettingsStore({ file: paths.settings, table: machineSettingsTable })
  const perf = createPerfSampler()

  const devicesFile = openDevicesFile(paths.devices)
  const pairing = new PairingService({
    runtimePublicKey: keys.publicKey,
    store: devicesFile,
    addresses: () => network.addresses(),
    sameNetworkProblem: () => sameNetworkProblem(),
  })
  // Every client is a device of the machine, whatever carried it in, and
  // removing a device drops its connections with everything in them.
  lifecycle.onClientConnected((client) => pairing.connected(client.device))
  pairing.onRevoked((publicKey) => {
    rpc.disconnect((connection) => connection.client?.device.publicKey === publicKey, 'device removed')
  })

  // Agent notifications reach paired devices through Cate Connect while
  // they are away; an unpaired device stops getting them.
  const pushFile = openPushFile(paths.push)
  const push = createPushService({
    machineId,
    store: pushFile,
    sender: () => network.registration(),
    log: log.child('push'),
  })
  pairing.onRevoked((publicKey) => push.forgetDevice(fingerprint(hexToBytes(publicKey))))

  // What the person has on this computer, one for all its workspaces: the
  // agent CLIs and the GitHub account, with their sign-ins.
  const toolEnv = () => withoutInheritedHookIdentity(process.env)
  const agents = createMachineAgents({ homeDir: os.homedir(), agentsDir: paths.agents, env: toolEnv, log: log.child('agents') })
  const github = createGithubAccount({ env: toolEnv })

  const workspacesFile = openWorkspacesFile(paths.workspaces)
  const open = new Map<string, Workspace>()
  const workspaces = createWorkspaces({
    file: workspacesFile,
    async openWorkspace(entry) {
      const listed = () => workspacesFile.get().workspaces.find((w) => w.id === entry.id) ?? entry
      const workspace = await openWorkspace({
        cateHome: home,
        endpoint,
        version,
        installDir,
        settings,
        agents,
        github,
        log,
        notifyAway: (event) => {
          push.notify({ id: entry.id, name: listed().name }, { ...event, subject: notificationSubject(event).name })
            .catch((err: Error) => log.warn('push failed: %s', err.message))
        },
        countPerf: (name) => perf.count(name),
        ...(options.panels ? { panels: options.panels } : {}),
      }, listed)
      return {
        ...workspace,
        async start() {
          await options.beforeStart?.(workspace)
          await workspace.start()
          open.set(entry.id, workspace)
        },
        async close() {
          open.delete(entry.id)
          await workspace.close()
        },
      }
    },
    server: !(options.sleeps ?? machineSleeps()),
    held: () => power.state().requested,
    onChange: () => lifetime.check(),
    log: log.child('workspaces'),
    lifetime: options.lifetime,
    closeDeadlineMs: options.closeDeadlineMs,
  })

  const power = createPowerService({
    busy: () => workspaces.keepsRunning(),
    screen: () => settings.get('keepScreenOn'),
    lid: (changed) => createLid({ changed }),
    onError: (err) => log.warn('keep-awake helper failed: %s', err.message),
  })

  let resolveStopped!: (reason: StopReason) => void
  const stopped = new Promise<StopReason>((resolve) => { resolveStopped = resolve })
  let stopping: Promise<void> | null = null
  const stoppingListeners = new Set<(reason: StopReason['kind']) => void>()
  const stop = (reason: StopReason): Promise<void> => {
    stopping ??= (async () => {
      log.info('stopping (%s)', reason.kind)
      // The socket closes early: a stuck step below would leave a process
      // that serves nobody but still holds the files. The process exits once
      // `stopped` resolves (main.ts).
      const deadline = setTimeout(() => {
        log.warn('stop did not finish within %d ms; exiting anyway', RUNTIME_STOP_DEADLINE_MS)
        resolveStopped(reason)
      }, RUNTIME_STOP_DEADLINE_MS)
      deadline.unref()
      // State files first: the deadline must not cut off a pairing or a
      // setting made just before the stop. They are written again below.
      const files = [settings, devicesFile, pushFile, workspacesFile, secrets]
      for (const file of files) file.flushSync()
      // Clients learn why before their connections close.
      for (const listener of [...stoppingListeners]) listener(reason.kind)
      if (stoppingListeners.size > 0) await new Promise((resolve) => setTimeout(resolve, 50))
      lifetime.dispose()
      clearInterval(relink)
      // Stop accepting, then the workspaces, then state files.
      const closing = workspaces.closeAll()
      await network.dispose()
      rpc.close()
      await listener.close()
      await closing
      agents.dispose()
      github.dispose()
      power.dispose()
      await removeSocket(endpoint)
      for (const file of files) file.dispose()
      clearTimeout(deadline)
      resolveStopped(reason)
    })()
    return stopping
  }

  rpc.register(runtimeCapability, runtimeCapabilityImpl({
    machineId,
    machineName: computerName(),
    version,
    rpc,
    presence: lifecycle,
    workspaceClients: () => workspaces.clients(),
    perf,
    endpoints: () => {
      const mode = settings.get('runtimeNetwork')
      return mode === 'off' ? [] : pairingEndpoints(network.addresses(), mode)
    },
    busy: () => workspaces.busy(),
    stop: () => void stop({ kind: 'stop' }),
    onStopping(listener) {
      stoppingListeners.add(listener)
      return () => { stoppingListeners.delete(listener) }
    },
    async prepareUpdate(next, onProgress) {
      const dir = await ensureRuntimeInstalled({ ...next, cateHome: home, fetch: options.fetch, onProgress })
      return () => { setTimeout(() => void stop({ kind: 'update', version: next.build ?? next.version, installDir: dir }), 20) }
    },
  }))
  rpc.register(workspacesCapability, workspacesCapabilityImpl(workspaces))
  rpc.register(settingsCapability, settingsCapabilityImpl(createSettingsHandlers(settings)))
  rpc.register(pairingCapability, pairingCapabilityImpl(pairing))
  rpc.register(tunnelCapability, tunnelCapabilityImpl())
  rpc.register(powerCapability, powerCapabilityImpl(power))
  rpc.register(pushCapability, pushCapabilityImpl(push))
  rpc.register(agentClisCapability, agents.capability())
  rpc.register(githubCapability, githubCapabilityImpl(github))

  // The daemon runs while a client is connected, a workspace is open or
  // network access is on. Nobody is waited for once the last workspace closed.
  let dropped = true
  const lifetime = createLifetime({
    ...options.lifetime,
    users: () => rpc.connections().filter((c) => c.client !== null).length + workspaces.openCount(),
    held: () => settings.get('runtimeNetwork') !== 'off' || power.state().requested,
    leftOnPurpose: () => !dropped,
    stop: () => void stop({ kind: 'idle' }),
  })
  lifecycle.onClientConnected(() => lifetime.check())
  lifecycle.onClientGone((_client, onPurpose) => {
    dropped = !onPurpose && workspaces.openCount() === 0
    lifetime.check()
  })
  settings.subscribe(() => {
    power.refresh()
    workspaces.check()
    lifetime.check()
  })

  const network = createNetworkAccess({
    runtimeKeys: keys,
    peers: createNetworkPeers({ channels, runtimeKeys: keys, pairing, log: log.child('network') }),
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
  await network.open()
  await writeInfo(network.endpoints())
  listener.open()
  log.info('serving %s on %s', machineId, endpoint)

  return {
    kind: 'serving',
    daemon: { machineId, cateHome: home, paths, endpoint, rpc, settings, pairing, network, workspaces, workspace: (id) => open.get(id), stop, stopped },
  }
}

async function removeSocket(endpoint: string): Promise<void> {
  if (process.platform === 'win32') return
  try {
    if ((await fs.lstat(endpoint)).isSocket()) await fs.rm(endpoint, { force: true })
  } catch { /* already gone */ }
}
