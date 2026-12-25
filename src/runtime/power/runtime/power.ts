// Keeps the machine awake through a platform helper process that lives only
// while it is needed and dies with the daemon: each helper waits on the
// daemon's pid, so a crashed daemon never leaves the machine awake.

import { spawn as nodeSpawn, type ChildProcess } from 'node:child_process'
import { existsSync } from 'node:fs'
import { RpcError, type ChannelEvent } from '@kernel/rpc/contract'
import type { CapabilityImpl } from '@kernel/rpc/runtime'
import type { Lid } from './lid'
import { isKeepAwakeDuration, type KeepAwakeDuration, type PowerState, type powerCapability } from '../contract'

export interface HelperCommand {
  command: string
  args: string[]
}

/** Linux desktops blank the screen on their own, whatever systemd holds; each
 *  has its own command that prevents it while another one runs. */
const SCREEN_COMMANDS: ReadonlyArray<[desktop: RegExp, command: string[]]> = [
  [/GNOME|Unity|Budgie/i, ['gnome-session-inhibit', '--inhibit', 'idle', '--reason', 'Cate keeps the screen on']],
  [/Cinnamon/i, ['cinnamon-session-inhibit', '--inhibit', 'idle', '--reason', 'Cate keeps the screen on']],
  [/MATE/i, ['mate-session-inhibit', '--inhibit', 'idle', '--reason', 'Cate keeps the screen on']],
  [/KDE/i, ['kde-inhibit', '--power', '--screenSaver']],
]

/** The command of this Linux desktop, or null when it has none installed. */
export function linuxScreenCommand(env: NodeJS.ProcessEnv = process.env, exists: (file: string) => boolean = existsSync): string[] | null {
  const command = SCREEN_COMMANDS.find(([desktop]) => desktop.test(env.XDG_CURRENT_DESKTOP ?? ''))?.[1]
  return command && (env.PATH ?? '').split(':').some((dir) => exists(`${dir}/${command[0]}`)) ? command : null
}

/** The helper is one process on macOS and Windows, a chain of them on Linux:
 *  there it gets a group of its own, which ends as one. */
function spawnGroup(command: string, args: string[]): ChildProcess {
  const child = nodeSpawn(command, args, { stdio: 'ignore', windowsHide: true, detached: process.platform === 'linux' })
  if (process.platform === 'linux') child.kill = (signal) => child.pid !== undefined && process.kill(-child.pid, signal)
  return child
}

/** The helper that holds the machine awake until `pid` exits, with its screen
 *  on when `screen` (where the machine can). */
export function powerHelperCommand(platform: NodeJS.Platform, pid: number, screen = false, linuxScreen: readonly string[] = []): HelperCommand | null {
  switch (platform) {
    case 'darwin':
      return { command: 'caffeinate', args: [...(screen ? ['-d'] : []), '-i', '-w', String(pid)] }
    case 'linux':
      return {
        command: 'systemd-inhibit',
        args: ['--what=idle:sleep', '--who=Cate', '--why=Workspace work is running', '--mode=block',
          ...(screen ? linuxScreen : []), 'tail', `--pid=${pid}`, '-f', '/dev/null'],
      }
    case 'win32': {
      // ES_CONTINUOUS | ES_SYSTEM_REQUIRED (| ES_DISPLAY_REQUIRED), held by this thread until it exits.
      const script = [
        `$k = Add-Type -Name Power -Namespace Cate -PassThru -MemberDefinition '[DllImport("kernel32.dll")] public static extern uint SetThreadExecutionState(uint f);'`,
        `[void]$k::SetThreadExecutionState([uint32]${screen ? 2147483651 : 2147483649})`,
        `Wait-Process -Id ${pid}`,
      ].join('; ')
      return { command: 'powershell.exe', args: ['-NoProfile', '-NonInteractive', '-Command', script] }
    }
    default:
      return null
  }
}

export interface PowerDeps {
  /** True while a workspace is kept going (`createKeepRunning`). */
  busy: () => boolean
  /** A request also keeps the screen on; work alone never does. Default no. */
  screen?: () => boolean
  /** Running with the lid closed; `changed` is called when its state does. */
  lid?: (changed: () => void) => Lid
  platform?: NodeJS.Platform
  /** `linuxScreenCommand`, on Linux. */
  linuxScreen?: string[] | null
  pid?: number
  spawn?: (command: string, args: string[]) => ChildProcess
  now?: () => number
  /** How often `busy` is re-read. Default 5 s. */
  pollMs?: number
  onError?: (err: Error) => void
}

export interface PowerService {
  state(): PowerState
  set(duration: KeepAwakeDuration): PowerState
  setLid(on: boolean): Promise<PowerState>
  subscribe(listener: (state: PowerState) => void): () => void
  /** Re-reads `busy` and `screen` now instead of at the next poll. */
  refresh(): void
  dispose(): void
}

export function createPowerService(deps: PowerDeps): PowerService {
  const platform = deps.platform ?? process.platform
  const pid = deps.pid ?? process.pid
  const spawnHelper = deps.spawn ?? spawnGroup
  const linuxScreen = platform !== 'linux' ? null : deps.linuxScreen === undefined ? linuxScreenCommand() : deps.linuxScreen
  const canKeepScreenOn = platform === 'darwin' || platform === 'win32' || linuxScreen !== null
  const now = deps.now ?? Date.now
  const listeners = new Set<(state: PowerState) => void>()

  let requested = false
  let endsAt: number | null = null
  let requestTimer: ReturnType<typeof setTimeout> | null = null
  let busy = false
  let helper: ChildProcess | null = null
  /** The helper started last was to keep the screen on. */
  let helperScreen = false
  // A helper that failed to start is not retried until the next change of
  // want, so a missing `caffeinate` does not respawn every poll.
  let helperFailed = false
  let last = ''
  let lid: Lid | null = null

  const state = (): PowerState => ({ requested, endsAt: requested ? endsAt : null, busy, holding: helper !== null, canKeepScreenOn, lid: lid?.state() ?? null })

  const publish = () => {
    const current = state()
    const key = JSON.stringify(current)
    if (key === last) return
    last = key
    for (const listener of [...listeners]) {
      try { listener(current) } catch { /* isolate listeners */ }
    }
  }

  lid = deps.lid?.(publish) ?? null

  const release = () => {
    const child = helper
    helper = null
    if (child) try { child.kill() } catch { /* gone */ }
  }

  const hold = (screen: boolean) => {
    if (screen !== helperScreen) {
      helperFailed = false
      release()
      helperScreen = screen
    }
    if (helper || helperFailed) return
    const cmd = powerHelperCommand(platform, pid, screen, linuxScreen ?? [])
    if (!cmd) return
    let child: ChildProcess
    try {
      child = spawnHelper(cmd.command, cmd.args)
    } catch (err) {
      helperFailed = true
      deps.onError?.(err as Error)
      return
    }
    helper = child
    const gone = (err?: Error) => {
      if (helper !== child) return
      helper = null
      helperFailed = true
      if (err) deps.onError?.(err)
      publish()
    }
    child.once('error', gone)
    child.once('exit', () => gone())
  }

  const apply = () => {
    const want = requested || busy
    if (want) hold(requested && canKeepScreenOn && (deps.screen?.() ?? false))
    else {
      helperFailed = false
      release()
    }
    publish()
  }

  const refresh = () => {
    busy = deps.busy()
    apply()
  }

  const poll = setInterval(refresh, deps.pollMs ?? 5000)
  poll.unref?.()
  refresh()

  const service: PowerService = {
    state,
    set(duration) {
      if (!isKeepAwakeDuration(duration)) throw new RpcError('rejected', 'Expected a keep-awake duration')
      if (requestTimer) clearTimeout(requestTimer)
      requestTimer = null
      requested = duration !== false
      endsAt = typeof duration === 'number' ? now() + duration * 60_000 : null
      if (endsAt !== null) {
        requestTimer = setTimeout(() => {
          requested = false
          endsAt = null
          requestTimer = null
          lid?.release()
          apply()
        }, endsAt - now())
        requestTimer.unref?.()
      }
      helperFailed = false
      if (!requested) lid?.release()
      apply()
      return state()
    },
    async setLid(on) {
      if (!lid) throw new RpcError('rejected', 'This machine has no lid')
      if (!on) {
        if (lid.state() === 'left') await lid.restore()
        else lid.release()
      } else if (await lid.hold() && !requested) service.set(null)
      return state()
    },
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    refresh,
    dispose() {
      clearInterval(poll)
      if (requestTimer) clearTimeout(requestTimer)
      listeners.clear()
      lid?.release()
      release()
    },
  }
  return service
}

export function powerCapabilityImpl(service: PowerService): CapabilityImpl<typeof powerCapability> {
  return {
    get: () => service.state(),
    set: ({ duration }) => service.set(duration),
    setLid: ({ on }) => service.setLid(on),
    subscribe(_params, sink) {
      let rev = 0
      const emit = (event: ChannelEvent<PowerState, Partial<PowerState>>) => sink.emit(event)
      emit({ kind: 'snapshot', rev, snapshot: service.state() })
      return service.subscribe((snapshot) => emit({ kind: 'change', rev: ++rev, change: snapshot }))
    },
  }
}
