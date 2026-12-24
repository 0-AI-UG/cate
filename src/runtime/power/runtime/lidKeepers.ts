// What keeps a machine running while its lid is closed, per platform. Each is a
// keeper process that ends by itself when it is let go, when the daemon dies
// and on a low battery, and then puts back what it changed.
//
// - macOS has one switch, `pmset disablesleep`. It needs an administrator and
//   outlives the process that set it, and a restart. So the keeper runs as root,
//   started through the password prompt of macOS, for as long as a token process
//   of ours lives: ending it needs no second prompt. Keepers mark themselves in
//   a folder only root writes, so the last of several workspaces turns sleep on
//   again, and sleep that a power cut left off is noticed.
// - Linux has a lock for it (`handle-lid-switch`), which goes with its process.
// - Windows has a setting of the power plan, the person's own to change. The
//   keeper notes the old one in the registry; the last one puts it back, and one
//   that a power cut left is put back at the next start.

import { execFile, spawn as nodeSpawn, type ChildProcess } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { RpcError } from '@kernel/rpc/contract'

const LOW_BATTERY = 20

/** A keeper at work. */
export interface Grip {
  release(): void
  /** Resolves when the keeper ended, by itself or let go. */
  gone: Promise<void>
}

export interface LidKeeper {
  /** Null when the machine has no lid; `left` when a restart left it not
   *  sleeping and only the person can change that. */
  detect(): Promise<'off' | 'left' | null>
  /** Null when the person said no, or `signal` came first. */
  start(signal: AbortSignal): Promise<Grip | null>
  /** Ends what `left` means; false when the person said no. */
  restore?(): Promise<boolean>
}

type Run = (command: string, args: string[], signal?: AbortSignal) => Promise<string>
type Spawn = (command: string, args: string[]) => ChildProcess

const runCommand: Run = (command, args, signal) =>
  new Promise((resolve, reject) => {
    execFile(command, args, { signal, windowsHide: true }, (err, stdout, stderr) => err ? reject(new Error(stderr.trim() || err.message)) : resolve(stdout))
  })

const lowBattery = () => new RpcError('rejected', `The battery is below ${LOW_BATTERY}%. Connect power first.`)

export function lidKeeper(platform: NodeJS.Platform = process.platform): LidKeeper | null {
  switch (platform) {
    case 'darwin': return macKeeper()
    case 'linux': return linuxKeeper()
    case 'win32': return windowsKeeper()
    default: return null
  }
}

// --- macOS ---------------------------------------------------------------------

const MARKERS = '/var/db'
const MARKER = 'cate-lid.'

/** macOS, as root: run as `sh -c MAC_KEEPER cate-lid <token pid> <markers folder> <seconds between checks>`. */
export const MAC_KEEPER = `
token=$1; dir=$2; every=$3
others() {
  for f in "$dir"/${MARKER}*; do
    p=\${f##*.}
    [ "$p" != "$$" ] && ps -p "$p" -o command= 2>/dev/null | grep -q cate-lid && return 0
  done
  return 1
}
low() {
  b=$(pmset -g batt)
  case "$b" in *"Battery Power"*) ;; *) return 1 ;; esac
  n=$(printf '%s\\n' "$b" | sed -n 's/.*[^0-9]\\([0-9][0-9]*\\)%.*/\\1/p' | head -n 1)
  [ -n "$n" ] && [ "$n" -lt ${LOW_BATTERY} ]
}
end() {
  trap - EXIT
  if others; then rm -f "$dir/${MARKER}$$"
  else pmset -a disablesleep 0; rm -f "$dir"/${MARKER}*
  fi
}
kill -0 "$token" 2>/dev/null || exit 0
trap '' HUP
trap end EXIT
trap 'exit 0' TERM INT
: > "$dir/${MARKER}$$"
pmset -a disablesleep 1
while kill -0 "$token" 2>/dev/null; do
  if low; then kill "$token"; break; fi
  sleep "$every"
done
`

const RESTORE = `/usr/bin/pmset -a disablesleep 0 && /bin/rm -f ${MARKERS}/${MARKER}*`

const quoted = (text: string): string => `'${text.replaceAll("'", `'\\''`)}'`

/** Runs a shell command as root after the password prompt of macOS. */
const asAdmin = (command: string, prompt: string): string[] => [
  '-e', 'on run argv',
  '-e', 'do shell script (item 1 of argv) with prompt (item 2 of argv) with administrator privileges',
  '-e', 'end run',
  command, prompt,
]

export interface MacDeps {
  /** Resolves with stdout; rejects when the command fails or is aborted. */
  run?: Run
  spawn?: Spawn
  /** The names in the markers folder. */
  markers?: () => string[]
  /** How long the keeper has to turn sleep off. */
  startMs?: number
}

export function macKeeper(deps: MacDeps = {}): LidKeeper {
  const run = deps.run ?? runCommand
  const spawnToken: Spawn = deps.spawn ?? ((command, args) => nodeSpawn(command, args, { stdio: 'ignore' }))
  const markers = deps.markers ?? (() => fs.readdirSync(MARKERS).filter((name) => name.startsWith(MARKER)))

  const sleepDisabled = async (): Promise<boolean> => /SleepDisabled\s+1/.test(await run('/usr/bin/pmset', ['-g']))
  const batteryLow = async (): Promise<boolean> => {
    const battery = await run('/usr/bin/pmset', ['-g', 'batt'])
    const percent = /(\d+)%/.exec(battery)?.[1]
    return battery.includes('Battery Power') && percent !== undefined && Number(percent) < LOW_BATTERY
  }
  const keeperRuns = async (): Promise<boolean> => {
    for (const name of markers()) {
      const command = await run('/bin/ps', ['-p', name.slice(MARKER.length), '-o', 'command=']).catch(() => '')
      if (command.includes('cate-lid')) return true
    }
    return false
  }
  /** False when the person said no. */
  const admin = async (command: string, prompt: string, signal?: AbortSignal): Promise<boolean> => {
    try {
      await run('/usr/bin/osascript', asAdmin(command, prompt), signal)
      return true
    } catch (err) {
      if (signal?.aborted || (err as Error).message.includes('-128')) return false
      throw new RpcError('rejected', 'macOS did not allow the change. It needs an administrator of this Mac.')
    }
  }

  return {
    async detect() {
      // Only a machine with a lid has this property.
      if (!(await run('/usr/sbin/ioreg', ['-r', '-k', 'AppleClamshellState', '-d', '1'])).includes('AppleClamshellState')) return null
      return markers().length > 0 && await sleepDisabled() && !(await keeperRuns()) ? 'left' : 'off'
    },
    async start(signal) {
      if (await batteryLow()) throw lowBattery()
      // Somebody turned sleep off by hand: not ours to turn on again.
      if (markers().length === 0 && await sleepDisabled()) throw new RpcError('rejected', 'This Mac already runs with its lid closed: sleep was turned off with pmset.')
      if (signal.aborted) return null
      const token = spawnToken('/usr/bin/caffeinate', ['-i', '-w', String(process.pid)])
      let ended = false
      const gone = new Promise<void>((resolve) => {
        const end = (): void => { ended = true; resolve() }
        token.once('error', end)
        token.once('exit', end)
      })
      const release = (): void => { try { token.kill() } catch { /* gone */ } }
      let holds = false
      try {
        const keeper = `/bin/sh -c ${quoted(MAC_KEEPER)} cate-lid ${token.pid} ${MARKERS} 5 >/dev/null 2>&1 &`
        if (!token.pid || !await admin(keeper, 'Cate wants to keep this Mac running while its lid is closed.', signal)) return null
        const deadline = Date.now() + (deps.startMs ?? 5000)
        while (!signal.aborted && !(await sleepDisabled())) {
          if (ended || Date.now() > deadline) throw new RpcError('rejected', 'macOS did not turn sleep off.')
          await new Promise((resolve) => setTimeout(resolve, 200))
        }
        holds = !signal.aborted
        return holds ? { release, gone } : null
      } finally {
        if (!holds) release()
      }
    },
    // Another workspace's keeper turns sleep on again itself.
    restore: async () => await keeperRuns() || await admin(RESTORE, 'Cate wants to let this Mac sleep again when its lid is closed.'),
  }
}

// --- Linux and Windows ------------------------------------------------------------

/** Starts a keeper that prints `on` once it holds, or `low` on a low battery. */
function startKeeper(child: ChildProcess, release: () => void, signal: AbortSignal): Promise<Grip | null> {
  const gone = new Promise<void>((resolve) => {
    child.once('error', () => resolve())
    child.once('exit', () => resolve())
  })
  return new Promise((resolve, reject) => {
    signal.addEventListener('abort', () => { release(); resolve(null) }, { once: true })
    let said = ''
    child.stdout?.on('data', (chunk: Buffer) => {
      said += chunk.toString()
      if (/^on\b/m.test(said)) resolve({ release, gone })
      else if (/^low\b/m.test(said)) reject(lowBattery())
    })
    // `close`: what it said last has been read.
    const failed = (): void => reject(new RpcError('rejected', 'This computer did not allow running with its lid closed.'))
    child.once('close', failed)
    child.once('error', failed)
  })
}

/** Run as `sh -c LINUX_KEEPER cate-lid <daemon pid> <power supplies folder>
 *  <seconds between checks>`, under the lock. */
export const LINUX_KEEPER = `
low() {
  for d in "$supplies"/*; do
    [ "$(cat "$d/type" 2>/dev/null)" = Battery ] && [ "$(cat "$d/scope" 2>/dev/null)" != Device ] || continue
    [ "$(cat "$d/status" 2>/dev/null)" = Discharging ] && [ "$(cat "$d/capacity" 2>/dev/null || echo 100)" -lt ${LOW_BATTERY} ] && return 0
  done
  return 1
}
daemon=$1; supplies=$2; every=$3
if low; then echo low; exit 0; fi
echo on
while kill -0 "$daemon" 2>/dev/null && ! low; do sleep "$every"; done
`

export function linuxKeeper(deps: { spawn?: Spawn; inputDevices?: () => string } = {}): LidKeeper {
  const spawn: Spawn = deps.spawn ?? ((command, args) => nodeSpawn(command, args, { stdio: ['ignore', 'pipe', 'ignore'] }))
  const inputDevices = deps.inputDevices ?? (() => fs.readFileSync('/proc/bus/input/devices', 'utf8'))
  return {
    detect: async () => inputDevices().includes('Lid Switch') ? 'off' : null,
    async start(signal) {
      const child = spawn('systemd-inhibit', [
        '--what=handle-lid-switch', '--who=Cate', '--why=Running with the lid closed', '--mode=block',
        '/bin/sh', '-c', LINUX_KEEPER, 'cate-lid', String(process.pid), '/sys/class/power_supply', '5',
      ])
      return startKeeper(child, () => { child.kill() }, signal)
    },
  }
}

const LID_KEY = 'HKCU:\\Software\\Cate\\Lid'
const psQuoted = (text: string): string => `'${text.replaceAll("'", "''")}'`

/** The registry key holds `saved` (plan, lid action on power and on battery) and
 *  one value per keeper: its pid, with its start time. */
const windowsShared = (key: string): string => String.raw`
$ErrorActionPreference = 'Stop'
$key = ${psQuoted(key)}
$mutex = New-Object Threading.Mutex($false, 'Local\CateLid')
function Locked($do) {
  try { [void]$mutex.WaitOne() } catch { }
  try { & $do } finally { $mutex.ReleaseMutex() }
}
function Started($id) {
  $process = Get-Process -Id $id -ErrorAction SilentlyContinue
  if ($process) { $process.StartTime.ToFileTimeUtc().ToString() }
}
function Others {
  (Get-Item $key).Property | Where-Object { $_ -match '^\d+$' -and $_ -ne [string]$PID } | Where-Object {
    (Get-ItemProperty $key -Name $_).$_ -eq (Started $_)
  }
}
function Saved { (Get-ItemProperty $key -ErrorAction SilentlyContinue).saved }
function Set-Lid($plan, $ac, $dc) {
  powercfg /setacvalueindex $plan SUB_BUTTONS LIDACTION $ac | Out-Null
  $failed = $LASTEXITCODE
  powercfg /setdcvalueindex $plan SUB_BUTTONS LIDACTION $dc | Out-Null
  if ($failed -or $LASTEXITCODE) { return $false }
  powercfg /setactive SCHEME_CURRENT | Out-Null
  return $true
}
function Restore {
  if (-not (Test-Path $key) -or @(Others).Count -gt 0) { return }
  $saved = Saved
  if ($saved) { $old = $saved -split ' '; if (-not (Set-Lid $old[0] $old[1] $old[2])) { return } }
  Remove-Item $key -Recurse
}
`

/** Holds until the file `flag` goes or the process `pid` does. */
export const windowsKeeperScript = ({ pid, flag, key = LID_KEY }: { pid: number; flag: string; key?: string }): string => windowsShared(key) + String.raw`
Add-Type -AssemblyName System.Windows.Forms
function Low {
  $power = [Windows.Forms.SystemInformation]::PowerStatus
  $power.PowerLineStatus -eq 'Offline' -and $power.BatteryLifePercent -lt ${LOW_BATTERY / 100}
}
if (Low) { [Console]::Out.WriteLine('low'); exit }
try {
  Locked {
    if (-not (Test-Path $key)) { New-Item $key -Force | Out-Null }
    if (-not (Saved)) {
      $plan = [regex]::Match([string](powercfg /getactivescheme), '[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}').Value
      $values = [regex]::Matches(((powercfg /qh $plan SUB_BUTTONS LIDACTION) -join ' '), '0x[0-9a-fA-F]{8}')
      if ($values.Count -lt 2) { throw 'no lid action' }
      $ac = [Convert]::ToInt32($values[$values.Count - 2].Value, 16)
      $dc = [Convert]::ToInt32($values[$values.Count - 1].Value, 16)
      New-ItemProperty $key -Name saved -Value ('{0} {1} {2}' -f $plan, $ac, $dc) | Out-Null
    }
    New-ItemProperty $key -Name ([string]$PID) -Value (Started $PID) | Out-Null
    if (-not (Set-Lid ((Saved) -split ' ')[0] 0 0)) { throw 'refused' }
  }
  [Console]::Out.WriteLine('on')
  while ((Test-Path -LiteralPath ${psQuoted(flag)}) -and (Get-Process -Id ${pid} -ErrorAction SilentlyContinue) -and -not (Low)) { Start-Sleep -Seconds 1 }
} finally {
  Locked {
    Remove-ItemProperty $key -Name ([string]$PID) -ErrorAction SilentlyContinue
    Restore
  }
}
`

/** Puts back what a power cut left, and prints `lid` when there is one. */
export const windowsDetectScript = (key = LID_KEY): string => windowsShared(key) + String.raw`
Locked { Restore }
$power = Add-Type -Name Capabilities -Namespace Cate -PassThru -MemberDefinition '[DllImport("powrprof.dll")] [return: MarshalAs(UnmanagedType.U1)] public static extern bool GetPwrCapabilities([Out] byte[] capabilities);'
$bytes = New-Object byte[] 256
# SYSTEM_POWER_CAPABILITIES.LidPresent
if ($power::GetPwrCapabilities($bytes) -and $bytes[2]) { [Console]::Out.WriteLine('lid') }
`

export const powershell = (script: string): [string, string[]] => ['powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script]]

export function windowsKeeper(deps: { run?: Run; spawn?: Spawn } = {}): LidKeeper {
  const run = deps.run ?? runCommand
  const spawn: Spawn = deps.spawn ?? ((command, args) => nodeSpawn(command, args, { stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true }))
  return {
    detect: async () => /^lid\b/m.test(await run(...powershell(windowsDetectScript()))) ? 'off' : null,
    async start(signal) {
      // Killed, it could not put the setting back: it ends when this goes.
      const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'cate-lid-'))
      const child = spawn(...powershell(windowsKeeperScript({ pid: process.pid, flag: dir })))
      const release = (): void => { fs.rmSync(dir, { recursive: true, force: true }) }
      child.once('exit', release)
      return startKeeper(child, release, signal)
    },
  }
}
