// Bring older runtimes to this client's release, including compatible ones.
// Try once per machine while idle. Compatible shared runtimes stay usable;
// a sole busy client asks before stopping work. Incompatibility always blocks.

import { compareSemver, type RuntimeUpdateProgress } from '@runtime/daemon/contract'
import type { MachineConnection } from './machineConnection'
import type { Connections } from './registry'
import type { ConnectionState } from './state'

/** How long a restarting runtime may take to drop the connection. */
const RESTART_TIMEOUT_MS = 10_000
/** How long the restarted runtime may take to answer again. */
const RECONNECT_TIMEOUT_MS = 60_000
const PROGRESS_POLL_MS = 250

/** Which side of a mismatch is updated: the runtime to this client's
 *  version, or this app to the runtime's. */
export interface RuntimeMismatch {
  update: 'runtime' | 'app'
  runtimeVersion: string
  appVersion: string
}

/** A protocol mismatch that prevents using the workspace. */
export function runtimeMismatch(state: ConnectionState, appVersion: string): RuntimeMismatch | null {
  if (state.kind !== 'incompatible') return null
  const newer = compareSemver(state.runtimeVersion, appVersion) > 0
  return { update: newer ? 'app' : 'runtime', runtimeVersion: state.runtimeVersion, appVersion }
}

/** Older compatible releases are candidates for an idle update, not blockers. */
function updateCandidate(state: ConnectionState, appVersion: string): RuntimeMismatch | null {
  if (state.kind === 'connected' && state.runtimeVersion && compareSemver(state.runtimeVersion, appVersion) < 0) {
    return { update: 'runtime', runtimeVersion: state.runtimeVersion, appVersion }
  }
  return runtimeMismatch(state, appVersion)
}

/** One availability rule for every shell, including a confirmed restart. */
export function connectionUsable(state: ConnectionState, required: RuntimeMismatch | null, updating: boolean): boolean {
  return state.kind === 'connected' && required === null && !updating
}

/** An update this client runs: installing (with the runtime's progress, null
 *  until it reports one), then restarting until the machine is back. */
export type RuntimeUpdateRun =
  | { phase: 'installing'; progress: RuntimeUpdateProgress | null }
  | { phase: 'restarting' }

export interface RuntimeUpdates {
  /** Required protocol repair, or a sole client's release update awaiting
   *  confirmation. Compatible shared releases never require an update. */
  required(machine: MachineConnection): RuntimeMismatch | null
  /** The update this client runs on the machine, if any. */
  run(machine: MachineConnection): RuntimeUpdateRun | null
  /** The last update failure shown to the person, retained across connection states. */
  failure(machine: MachineConnection): string | null
  subscribe(listener: () => void): () => void
  /** Updates the runtime to this client's version and waits until it
   *  answers again. Resolves null once connected, else why not. */
  update(machine: MachineConnection): Promise<string | null>
  dispose(): void
}

export interface RuntimeUpdatesDeps {
  connections: Pick<Connections, 'getMachines' | 'subscribe'>
  /** This client's version and build: what the runtime is updated to. */
  version: string
  build?: string
}

/** Resolves true once `done(state)` holds, false after `ms`. */
function waitFor(machine: MachineConnection, done: (kind: ConnectionState['kind']) => boolean, ms: number): Promise<boolean> {
  return new Promise((resolve) => {
    const finish = (ok: boolean) => { clearTimeout(timer); off(); resolve(ok) }
    const timer = setTimeout(() => finish(false), ms)
    const off = machine.subscribe(() => { if (done(machine.state.kind)) finish(true) })
    if (done(machine.state.kind)) finish(true)
  })
}

export function createRuntimeUpdates(deps: RuntimeUpdatesDeps): RuntimeUpdates {
  const target = { version: deps.version, ...(deps.build ? { build: deps.build } : {}) }
  const runs = new Map<MachineConnection, RuntimeUpdateRun>()
  const failures = new Map<MachineConnection, string>()
  const required = new Map<MachineConnection, RuntimeMismatch>()
  const listeners = new Set<() => void>()
  const setRequired = (machine: MachineConnection, mismatch: RuntimeMismatch | null): void => {
    if (mismatch) required.set(machine, mismatch)
    else required.delete(machine)
    for (const listener of [...listeners]) listener()
  }
  const setRun = (machine: MachineConnection, run: RuntimeUpdateRun | null): void => {
    if (run) runs.set(machine, run)
    else runs.delete(machine)
    for (const listener of [...listeners]) listener()
  }

  const runUpdate = async (machine: MachineConnection, ifIdle: boolean): Promise<string | null> => {
    if (runs.has(machine)) return 'An update is already running.'
    failures.delete(machine)
    const finish = (failure: string | null): string | null => {
      // An idle refusal can simply mean there's running work and we need to ask first.
      if (failure && (!ifIdle || runs.get(machine)?.phase === 'restarting') && watched.has(machine)) failures.set(machine, failure)
      setRun(machine, null)
      return failure
    }
    const beforeRestart = machine.state
    const beforeEpoch = machine.rpc.remote?.epoch
    const api = machine.api.runtime
    setRun(machine, { phase: 'installing', progress: null })
    const poll = setInterval(() => {
      api.updateProgress().then(
        (progress) => { if (runs.get(machine)?.phase === 'installing') setRun(machine, { phase: 'installing', progress }) },
        () => clearInterval(poll),
      )
    }, PROGRESS_POLL_MS)
    try {
      await api.update({ ...target, ...(ifIdle ? { ifIdle } : {}) })
    } catch (err) {
      return finish(err instanceof Error && err.message ? err.message : 'The runtime did not answer.')
    } finally {
      clearInterval(poll)
    }
    setRun(machine, { phase: 'restarting' })
    if (!await waitFor(machine, () => machine.state !== beforeRestart, RESTART_TIMEOUT_MS)) {
      const pid = await api.info().then((info) => info.pid, () => null)
      return finish(pid
        ? `The runtime did not restart. Stop it (process ${pid}) and open the workspace again.`
        : 'The runtime did not restart. Stop it and open the workspace again.')
    }
    const settled = (kind: ConnectionState['kind']) => (kind === 'connected' || kind === 'incompatible')
      ? machine.rpc.remote?.epoch !== beforeEpoch
      : kind === 'refused' || kind === 'stopped' || kind === 'closed'
    const reconnected = await waitFor(machine, settled, RECONNECT_TIMEOUT_MS)
    if (!reconnected || machine.state.kind !== 'connected') return finish('The workspace did not reconnect after updating.')
    if (machine.state.runtimeVersion && compareSemver(machine.state.runtimeVersion, deps.version) < 0) return finish('The runtime restarted but still does not run this version.')
    if (machine.state.runtimeVersion === deps.version && deps.build && machine.rpc.remote?.build !== deps.build) return finish('The runtime restarted but still does not run this build.')
    setRequired(machine, null)
    return finish(null)
  }

  // The idle try, once per outdated machine.
  const tried = new Set<MachineConnection>()
  const watched = new Map<MachineConnection, () => void>()
  const check = (machine: MachineConnection): void => {
    const mismatch = updateCandidate(machine.state, deps.version)
    if (!mismatch) {
      if (machine.state.kind === 'connected') failures.delete(machine)
      setRequired(machine, null)
      tried.delete(machine)
      return
    }
    if (machine.state.kind === 'incompatible') setRequired(machine, mismatch)
    if (mismatch.update !== 'runtime' || tried.has(machine) || runs.has(machine)) return
    tried.add(machine)
    void runUpdate(machine, true).then(async (failed) => {
      if (!failed || machine.state.kind !== 'connected') return
      // The runtime's connected clients determine sharing, not the shell,
      // transport, saved pairings or an error's wording. This also keeps a
      // compatible shared workspace usable after an install/restart failure.
      const alone = await machine.api.runtime.info().then(
        (info) => info.clients.every((client) => client.clientId === machine.rpc.clientId),
        () => false,
      )
      const candidate = updateCandidate(machine.state, deps.version)
      if (alone && candidate) setRequired(machine, candidate)
    })
  }
  const sync = (): void => {
    const current = new Set(deps.connections.getMachines())
    for (const [machine, off] of watched) {
      if (current.has(machine)) continue
      off()
      watched.delete(machine)
      tried.delete(machine)
      required.delete(machine)
      failures.delete(machine)
    }
    for (const machine of current) {
      if (watched.has(machine)) continue
      watched.set(machine, machine.subscribe(() => check(machine)))
      check(machine)
    }
  }
  const stop = deps.connections.subscribe(sync)
  sync()

  return {
    required: (machine) => required.get(machine) ?? null,
    run: (machine) => runs.get(machine) ?? null,
    failure: (machine) => failures.get(machine) ?? null,
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    update: (machine) => runUpdate(machine, false),
    dispose() {
      stop()
      for (const off of watched.values()) off()
      watched.clear()
      failures.clear()
      listeners.clear()
    },
  }
}
