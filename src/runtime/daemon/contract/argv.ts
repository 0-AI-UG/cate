// The daemon's command line: `runtime.cjs serve [--detach]`, or
// `runtime.cjs bridge`. It serves this user's Cate home (`CATE_HOME`). Pure,
// so the desktop shell, the `cate` CLI and the daemon agree on it.

export type ParsedDaemonArgs =
  | { command: 'serve'; detach: boolean }
  /** Starts the daemon when nothing answers, then carries its local socket
   *  over stdin and stdout. */
  | { command: 'bridge' }
  | { command: 'error'; message: string }

export const DAEMON_USAGE = 'usage: runtime.cjs serve [--detach]\n       runtime.cjs bridge'

/** What `bridge` prints on stdout once it is connected; the bytes after it
 *  are the socket's. Anything before it (a chatty login file) is not. */
export const BRIDGE_READY = 'CATE-BRIDGE-READY\n'

export function parseDaemonArgv(argv: readonly string[]): ParsedDaemonArgs {
  const [command, ...rest] = argv
  if (command === 'bridge' && rest.length === 0) return { command: 'bridge' }
  if (command === 'serve' && rest.every((arg) => arg === '--detach')) return { command: 'serve', detach: rest.length > 0 }
  return { command: 'error', message: DAEMON_USAGE }
}

/** How long a local client keeps retrying after starting a runtime. */
export const START_LOCAL_BUDGET_MS = 10_000
