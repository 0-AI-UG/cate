// Setting up a runtime on a machine the client runs commands on (architecture
// 7.1): what the person types to name an SSH machine, the scripts the desktop
// shell pipes to the machine's `sh -s` (over SSH or in a WSL distro), and how
// their output reads. Pure.

import { isBuildId, runtimeTarget, type RuntimeTarget } from './install'
import type { Machine } from './machine'

/** How to reach a machine; the shell builds the `ssh` argv from these fields
 *  only, so no other ssh option ever reaches the command line. */
export interface SshTarget {
  /** `host`, `user@host` or a `~/.ssh/config` alias. */
  destination: string
  port?: number
  identityFile?: string
  /** `-J`: one jump host or a comma-separated chain. */
  jump?: string
}

/** A machine saved in the client settings (`sshMachines`). */
export interface SshMachine {
  id: string
  target: SshTarget
  /** The folder served last, offered first next time. */
  lastPath?: string
}

const HOST = /^[A-Za-z0-9_.%+@[\]:-]+$/

function validHost(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= 255 && !value.startsWith('-') && HOST.test(value)
}

export function isSshTarget(value: unknown): value is SshTarget {
  if (!value || typeof value !== 'object') return false
  const t = value as Record<string, unknown>
  if (!validHost(t.destination)) return false
  if (t.port !== undefined && !(Number.isInteger(t.port) && (t.port as number) > 0 && (t.port as number) < 65536)) return false
  if (t.identityFile !== undefined && !(typeof t.identityFile === 'string' && t.identityFile.length > 0
    && !t.identityFile.startsWith('-') && !/[\r\n\0]/.test(t.identityFile))) return false
  if (t.jump !== undefined && !(typeof t.jump === 'string' && t.jump.split(',').every(validHost))) return false
  return true
}

export function isSshMachine(value: unknown): value is SshMachine {
  if (!value || typeof value !== 'object') return false
  const m = value as Record<string, unknown>
  return typeof m.id === 'string' && m.id.length > 0 && isSshTarget(m.target)
    && (m.lastPath === undefined || typeof m.lastPath === 'string')
}

/** Splits like a shell would for the simple cases: spaces, '…' and "…". */
function words(text: string): string[] | null {
  const out: string[] = []
  let current: string | null = null
  let quote: '"' | "'" | null = null
  for (const ch of text) {
    if (quote) {
      if (ch === quote) quote = null
      else current = (current ?? '') + ch
    } else if (ch === '"' || ch === "'") {
      quote = ch
      current = current ?? ''
    } else if (/\s/.test(ch)) {
      if (current !== null) out.push(current)
      current = null
    } else {
      current = (current ?? '') + ch
    }
  }
  if (quote) return null
  if (current !== null) out.push(current)
  return out
}

export type ParsedSshCommand = { ok: true; target: SshTarget } | { ok: false; error: string }

/** Reads what the person typed: `user@host`, or an ssh command line with
 *  `-p`, `-i`, `-J` and `-l` (`ssh -p 2222 user@host`). */
export function parseSshCommand(text: string): ParsedSshCommand {
  const argv = words(text.trim())
  if (!argv) return { ok: false, error: 'A quote is not closed.' }
  if (argv[0] === 'ssh') argv.shift()
  const target: Partial<SshTarget> = {}
  let user: string | undefined
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]
    const flag = /^-([pilJ])(.*)$/.exec(arg)
    if (flag) {
      const value = flag[2] || argv[++i]
      if (value === undefined) return { ok: false, error: `-${flag[1]} needs a value.` }
      if (flag[1] === 'p') {
        const port = Number(value)
        if (!Number.isInteger(port) || port < 1 || port > 65535) return { ok: false, error: `${value} is not a port.` }
        target.port = port
      } else if (flag[1] === 'i') target.identityFile = value
      else if (flag[1] === 'J') target.jump = value
      else user = value
    } else if (arg.startsWith('-')) {
      return { ok: false, error: `${arg} is not supported. Put other options in ~/.ssh/config and use its host alias.` }
    } else if (target.destination === undefined) {
      target.destination = arg
    } else {
      return { ok: false, error: 'Only a host is expected, not a remote command.' }
    }
  }
  if (!target.destination) return { ok: false, error: 'Enter a host, like user@example.com.' }
  if (user && !target.destination.includes('@')) target.destination = `${user}@${target.destination}`
  const parsed = { ...target } as SshTarget
  return isSshTarget(parsed) ? { ok: true, target: parsed } : { ok: false, error: 'That is not a valid host.' }
}

/** A host the person's SSH config names, connected to by its alias (ssh
 *  applies the rest of the config itself). */
export interface SshConfigHost {
  alias: string
  hostName?: string
  user?: string
  port?: number
}

/** The concrete hosts of one ssh_config file, in order, and the files it
 *  includes (as written). Patterns (`*`, `?`, `!`) and `Match` blocks are
 *  skipped; as in ssh, the first value of a key wins. */
export function parseSshConfig(text: string): { hosts: SshConfigHost[]; includes: string[] } {
  const hosts = new Map<string, SshConfigHost>()
  const includes: string[] = []
  let current: SshConfigHost[] = []
  // A BOM and CRLF line ends, as Windows editors write them.
  for (const raw of text.replace(/^\uFEFF/, '').split(/\r?\n/)) {
    const line = raw.trim()
    if (!line || line.startsWith('#')) continue
    const match = /^(\S+?)(?:\s*=\s*|\s+)(.*)$/.exec(line)
    if (!match) continue
    const key = match[1].toLowerCase()
    const args = words(match[2].replace(/\s+#.*$/, '')) ?? []
    if (key === 'host') {
      current = args.filter((alias) => !/[*?!]/.test(alias) && validHost(alias)).map((alias) => {
        const host = hosts.get(alias) ?? { alias }
        hosts.set(alias, host)
        return host
      })
    } else if (key === 'match') {
      current = []
    } else if (key === 'include') {
      includes.push(...args)
    } else if (args[0] !== undefined) {
      for (const host of current) {
        if (key === 'hostname') host.hostName ??= args[0]
        else if (key === 'user') host.user ??= args[0]
        else if (key === 'port' && /^\d+$/.test(args[0])) host.port ??= Number(args[0])
      }
    }
  }
  return { hosts: [...hosts.values()], includes }
}

/** The target as an ssh command line, to show. */
export function formatSshTarget(target: SshTarget): string {
  const q = (s: string) => (/^[\w@%+=:,./~-]+$/.test(s) ? s : `'${s.replace(/'/g, `'\\''`)}'`)
  return ['ssh',
    ...(target.port ? ['-p', String(target.port)] : []),
    ...(target.identityFile ? ['-i', q(target.identityFile)] : []),
    ...(target.jump ? ['-J', target.jump] : []),
    target.destination,
  ].join(' ')
}

// ---- Scripts ---------------------------------------------------------------

/** Output lines the scripts mean are `CATE:<key>=<value>`; anything else (a
 *  chatty login file) is ignored. */
const MARK = 'CATE:'

/** `value` as one POSIX shell word, whatever it holds. Every module that
 *  writes shell quotes with this. */
export function shQuote(value: string): string {
  return `'${value.replace(/'/g, `'\\''`)}'`
}

/** Sets `p` to `path` made absolute: empty or `~` is the home dir, relative
 *  paths are under it. */
function resolvePath(path: string): string {
  return [
    `p=${shQuote(path)}`,
    'case "$p" in',
    '  ""|"~") p="$HOME" ;;',
    '  "~/"*) p="$HOME/${p#\\~/}" ;;',
    '  /*) ;;',
    '  *) p="$HOME/$p" ;;',
    'esac',
  ].join('\n')
}

function installDir(build: string): string {
  if (!isBuildId(build)) throw new Error(`invalid build ${build}`)
  return `"$HOME/.cate/runtime/"${shQuote(build)}`
}

/** What the machine is and whether `build` is installed there. */
export function probeScript(build: string): string {
  const dir = installDir(build)
  return [
    `printf '${MARK}os=%s\\n' "$(uname -s)"`,
    `printf '${MARK}arch=%s\\n' "$(uname -m)"`,
    // The runtime's Node is built against glibc.
    `ldd --version 2>&1 | grep -qi musl && printf '${MARK}musl=1\\n'`,
    `printf '${MARK}home=%s\\n' "$HOME"`,
    `[ -f ${dir}/.ok ] && [ -x ${dir}/cate/bin/cate ] && printf '${MARK}installed=1\\n'`,
    `command -v tar >/dev/null 2>&1 && printf '${MARK}tar=1\\n'`,
    'exit 0',
  ].join('\n')
}

/** Installs the runtime tarball on stdin as `build` (run with `sh -c`, the
 *  desktop streaming the tarball in), as `scripts/install.sh` lays it out. A
 *  tarball of another build is refused. */
export function pushInstallScript(build: string): string {
  const dir = installDir(build)
  return [
    'set -e',
    'root="$HOME/.cate/runtime"',
    'mkdir -p "$root"',
    'chmod 700 "$HOME/.cate"',
    'tmp=$(mktemp -d "$root/.install-$$-XXXXXX")',
    `trap 'rm -rf "$tmp"' EXIT INT TERM`,
    'tar -xzf - -C "$tmp"',
    '[ -f "$tmp/runtime.cjs" ] && [ -x "$tmp/runtime/bin/node" ] && [ -f "$tmp/BUILD" ] || { echo "The runtime tarball is incomplete." >&2; exit 1; }',
    'got=$(tr -d \'[:space:]\' <"$tmp/BUILD")',
    `[ "$got" = ${shQuote(build)} ] || { echo "The runtime tarball is build $got, not this app's "${shQuote(build)}"." >&2; exit 1; }`,
    // Another install of this build may have finished meanwhile.
    `if [ ! -f ${dir}/.ok ]; then printf '%s' "$got" >"$tmp/.ok"; rm -rf ${dir}; mv "$tmp" ${dir}; fi`,
    'printf \'%s\\n\' "$got" >"$root/current"',
  ].join('\n')
}

/** The folders in `path`. */
export function listDirScript(path: string): string {
  return [
    resolvePath(path),
    `cd -- "$p" 2>/dev/null || { printf '${MARK}error=%s is not a folder\\n' "$p"; exit 0; }`,
    `printf '${MARK}path=%s\\n' "$(pwd)"`,
    'for e in .* *; do',
    '  [ "$e" = . ] || [ "$e" = .. ] && continue',
    `  [ -d "$e" ] && printf '${MARK}dir=%s\\n' "$e"`,
    'done',
    'exit 0',
  ].join('\n')
}

/** Creates `path` (and its parents). */
export function mkdirScript(path: string): string {
  return [
    resolvePath(path),
    `mkdir -p -- "$p" 2>/dev/null || { printf '${MARK}error=could not create %s\\n' "$p"; exit 0; }`,
    `printf '${MARK}path=%s\\n' "$(cd -- "$p" && pwd)"`,
  ].join('\n')
}

// ---- Output ----------------------------------------------------------------

/** The `CATE:` lines of a script's output, by key; repeated keys collect. */
export function readMarked(stdout: string): Map<string, string[]> {
  const out = new Map<string, string[]>()
  for (const line of stdout.split(/\r?\n/)) {
    if (!line.startsWith(MARK)) continue
    const eq = line.indexOf('=')
    if (eq < 0) continue
    const key = line.slice(MARK.length, eq)
    out.set(key, [...(out.get(key) ?? []), line.slice(eq + 1)])
  }
  return out
}

export interface SshProbe {
  /** The runtime target of the machine, or null when none is built for it. */
  target: RuntimeTarget | null
  /** `uname -s` and `uname -m`, to name an unsupported machine. */
  system: string
  home: string
  /** This app's build is installed there. */
  installed: boolean
  /** `tar` is there to unpack the runtime. */
  canInstall: boolean
}

export function parseProbe(stdout: string): SshProbe {
  const m = readMarked(stdout)
  const first = (key: string) => m.get(key)?.[0] ?? ''
  const os = first('os')
  const arch = first('arch')
  const platform = os === 'Linux' && !m.has('musl') ? 'linux' : os === 'Darwin' ? 'darwin' : os.toLowerCase()
  const cpu = arch === 'x86_64' || arch === 'amd64' ? 'x64' : arch === 'aarch64' || arch === 'arm64' ? 'arm64' : arch
  if (!os) throw new Error('The machine did not answer like a Unix shell.')
  return {
    target: runtimeTarget(platform, cpu),
    system: `${os}${m.has('musl') ? ' (musl)' : ''} ${arch}`.trim(),
    home: first('home'),
    installed: m.has('installed'),
    canInstall: m.has('tar'),
  }
}

export interface SshDirListing {
  path: string
  dirs: string[]
}

export function parseDirListing(stdout: string): SshDirListing {
  const m = readMarked(stdout)
  const error = m.get('error')?.[0]
  if (error) throw new Error(error)
  const path = m.get('path')?.[0]
  if (!path) throw new Error('The machine did not list the folder.')
  const dirs = (m.get('dir') ?? []).sort((a, b) => {
    const hidden = Number(a.startsWith('.')) - Number(b.startsWith('.'))
    return hidden || a.localeCompare(b)
  })
  return { path, dirs }
}

export function parseMkdir(stdout: string): string {
  const m = readMarked(stdout)
  const error = m.get('error')?.[0]
  if (error) throw new Error(error)
  const path = m.get('path')?.[0]
  if (!path) throw new Error('The machine did not create the folder.')
  return path
}

/** What a client shell offers to set up and browse a machine. */
export interface MachineSetup {
  /** Installs this app's runtime there unless it is installed already. */
  ensureRuntime(machine: Machine): Promise<SshProbe & { installedNow: boolean }>
  listDir(machine: Machine, path: string): Promise<SshDirListing>
  /** Creates the folder; its absolute path. */
  mkdir(machine: Machine, path: string): Promise<string>
  /** The WSL distros of this machine; empty where there is no WSL. */
  wslDistros(): Promise<string[]>
  /** The hosts this device's SSH config names; empty without one. */
  sshHosts(): Promise<SshConfigHost[]>
  /** Stops what still runs on the machine for this client (an install, a
   *  listing): the person closed what asked for it. */
  cancel(machine: Machine): Promise<void>
}
