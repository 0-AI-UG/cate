// The `runtime` host capability (architecture 7.9, 7.10).

import { defineCapability, method, stream, type ClientFeature, type DeviceInfo } from '@kernel/rpc/contract'
import type { NetworkEndpoint } from '@runtime/transports/contract'

export interface RuntimeClientInfo {
  clientId: string
  device: DeviceInfo
  features: ClientFeature[]
}

export interface RuntimeStatus {
  runtimeId: string
  root: string
  /** The machine it runs on, as its owner knows it (its host name). Absent
   *  from older runtimes. */
  machineName?: string
  /** The machine sleeps on its own (a laptop or desktop, not a server), so
   *  keeping it awake means something. Absent from older runtimes. */
  machineSleeps?: boolean
  version: string
  pid: number
  clients: RuntimeClientInfo[]
  /** Where paired devices reach it now (its addresses change with the
   *  network); empty with network access off. Absent from older runtimes. */
  endpoints?: NetworkEndpoint[]
}

export interface RuntimePerfSample {
  pid: number
  platform: string
  windowMs: number
  /** Percent of one core over the window. */
  cpu: number
  rssMB: number
  eventLoop: { p95Ms: number; maxMs: number }
  /** Per-name rates contributed by modules (process scans, spawns). */
  counters: Record<string, number>
}

/** A runtime update before its restart: downloading the release (`total`
 *  null when the server does not say), then extracting it. */
export type RuntimeUpdateProgress =
  | { phase: 'download'; received: number; total: number | null }
  | { phase: 'install' }

/** How far installing a runtime is: downloading its release, sending the
 *  tarball to another machine (SSH, WSL), unpacking it. */
export type RuntimeInstallProgress =
  | RuntimeUpdateProgress
  | { phase: 'upload'; received: number; total: number }

/** A kind of running work (architecture 7.4). */
export type WorkKind = 'agents' | 'commands'

/** One piece of running work: an agent in a turn, or a program in a
 *  terminal other than its shell. */
export interface RunningWork {
  kind: WorkKind
  /** The panel title, or the program's name. */
  label: string
  panelId?: string
}

/** What happens to the runtime once every connection of the caller's device
 *  is gone (`runtime.whenLeft`). */
export interface LeaveOutcome {
  /** It stops: no other device is connected and `keepRunningWhile` does not
   *  hold without this one. */
  stops: boolean
  /** Names of the other devices connected now. */
  otherDevices: string[]
  /** What runs now; it ends when the runtime stops. */
  work: RunningWork[]
}

export const runtimeCapability = defineCapability('runtime', {
  methods: {
    /** Answered at any version, so a client can tell what it talks to. */
    info: method<void, RuntimeStatus>({ anyVersion: true }),
    /** Stops the runtime and everything it runs. */
    stop: method<void, void>({ mutates: true }),
    /** What leaving would do (7.4), so a client can warn before it closes
     *  the workspace or quits. */
    whenLeft: method<void, LeaveOutcome>(),
    /** This device is leaving on purpose (it closes the workspace, or
     *  quits): once its connections are gone, nothing else connected and
     *  nothing holding, the runtime stops at once instead of after the idle
     *  grace period, which is for connections that drop. */
    leave: method<void, void>(),
    /** Restarts into the install of `build` (the client's), or of release
     *  `version` downloaded from GitHub Releases when that build is not on
     *  this machine; a release of another build is refused. Also for its own
     *  version (another build of it). With `ifIdle`, fails `dirty` while
     *  other compatible clients are connected (`data.reason: shared`) or work
     *  runs (`data.reason: busy`), checked before and after preparing the
     *  install. Answered at any version, so
     *  a runtime of another one can still be brought in line. */
    update: method<{ version: string; build?: string; ifIdle?: boolean }, void>({ mutates: true, anyVersion: true, timeoutMs: 0 }),
    /** Where the running `update` is (null: none), for a progress bar. */
    updateProgress: method<void, RuntimeUpdateProgress | null>({ anyVersion: true }),
    /** The first call starts sampling and returns an empty window. */
    perf: method<void, RuntimePerfSample>(),
  },
  streams: {
    /** Told before the runtime goes away and why, so clients can tell a
     *  deliberate stop (stay stopped) from a crash or update (reconnect). */
    lifecycle: stream<void, RuntimeLifecycleEvent>(),
  },
})

export type RuntimeStopReason = 'stop' | 'update' | 'idle' | 'signal'

export type RuntimeLifecycleEvent = { kind: 'stopping'; reason: RuntimeStopReason }

declare module '@kernel/rpc/contract' {
  interface CapabilityRegistry {
    runtime: typeof runtimeCapability
  }
}
