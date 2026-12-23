// The built `cate` CLI against a daemon with every module: commands run as a
// terminal of the workspace runs them (its launcher, token and socket), so
// everything between the command line and its effect is the real thing.
// POSIX only.

import { execFile } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { build } from 'esbuild'
import { apiCapability } from '@kernel/api/contract'
import { createLifecycleBus } from '@kernel/lifecycle/contract'
import { createLogger } from '@kernel/log/contract'
import { RpcClient, createCapabilityProxy } from '@kernel/rpc/client'
import { framePortOver } from '@kernel/rpc/contract'
import { sessionCapability } from '@panels/framework/contract'
import { RUNTIME_VERSION } from '@runtime/daemon/contract'
import { dialLocal } from '@runtime/transports/node'
import { MAIN_WINDOW, documentCapability, type DocChange, type DocOp, type PanelRecord } from '@workspace/document/contract'
import { workspaceCapability } from '@workspace/lifecycle/contract'
import { serveWorkspace, type Daemon } from '../runtime/daemon/entry'
import { envOutsideCate } from './outsideCate'

export interface CliResult { code: number; out: string; err: string }

export interface CliDaemon {
  daemon: Daemon
  /** A connected client, as the app is one. */
  client: RpcClient
  /** Changes the document, as this client does. */
  apply(change: DocChange): Promise<unknown>
  /** Runs an op on a panel's session, as its view does. */
  op(panelId: string, op: unknown): Promise<unknown>
  /** The panel's record in the document. */
  panel(panelId: string): Promise<PanelRecord | undefined>
  /** Opens a terminal panel running a shell, in a worktree or the root;
   *  resolves with the environment its CLI calls use. */
  shell(id: string, worktreeId?: string): Promise<NodeJS.ProcessEnv>
  screen(panelId: string): Promise<string>
  type(panelId: string, text: string): Promise<unknown>
  press(panelId: string, keys: string): Promise<unknown>
}

/** Builds the CLI into a new install directory. The caller removes it. */
export async function buildCliInstall(): Promise<string> {
  const install = fs.realpathSync(fs.mkdtempSync('/tmp/cate-i-'))
  await build({ entryPoints: ['src/cli/main.ts'], outfile: path.join(install, 'cate', 'dist', 'cli.cjs'), platform: 'node', format: 'cjs', bundle: true })
  return install
}

/** Runs `cate <args>` with a terminal's environment. */
export function runCate(env: NodeJS.ProcessEnv, cwd: string, args: readonly string[]): Promise<CliResult> {
  return new Promise((resolve) => {
    execFile('/bin/sh', ['-c', 'exec cate "$@"', 'sh', ...args], { env, cwd, timeout: 90_000 }, (error, stdout, stderr) =>
      resolve({ code: error ? Number(error.code ?? 1) : 0, out: stdout.trim(), err: stderr.trim() }))
  })
}

export async function until(check: () => unknown, what: string, timeoutMs = 20_000): Promise<void> {
  const deadline = Date.now() + timeoutMs
  while (!await check()) {
    if (Date.now() > deadline) throw new Error(`timed out: ${what}`)
    await new Promise((resolve) => setTimeout(resolve, 100))
  }
}

let counter = 0

/** Serves `root` as a trusted workspace, network access on loopback only.
 *  Cate's own data goes under `home`. */
export async function startCliDaemon({ root, install, home = process.env.HOME! }: { root: string; install: string; home?: string }): Promise<CliDaemon> {
  const result = await serveWorkspace({
    root,
    home,
    installDir: install,
    lifecycle: createLifecycleBus(),
    log: createLogger('test'),
    lan: { host: '127.0.0.1', port: 0, advertise: false, addresses: (port) => [`127.0.0.1:${port}`] },
  })
  if (result.kind !== 'serving') throw new Error('expected to serve')
  const { daemon } = result
  const client = new RpcClient({ version: RUNTIME_VERSION, identity: { client: { clientId: 'c1', device: { name: 'laptop', publicKey: 'fp' }, features: [] } } })
  await client.attach(framePortOver(await dialLocal(daemon.endpoint), 'stream'))
  await createCapabilityProxy(client, workspaceCapability).setTrust({ trusted: true })

  const api = createCapabilityProxy(client, apiCapability)
  const screen = async (panelId: string) => ((await api.call({ method: 'cate.terminal.read', args: { panelId } })) as { text: string }).text
  const type = (panelId: string, text: string) => api.call({ method: 'cate.terminal.type', args: { panelId, text } })
  const press = (panelId: string, keys: string) => api.call({ method: 'cate.terminal.press', args: { panelId, keys } })
  const apply = (change: DocChange) => createCapabilityProxy(client, documentCapability).apply({ op: { ...change, opId: { clientId: 'c1', counter: ++counter } } as DocOp })
  const shell = async (id: string, worktreeId?: string): Promise<NodeJS.ProcessEnv> => {
    await apply({ kind: 'addPanel', record: { id, type: 'terminal', title: id, fields: {}, ...(worktreeId ? { worktreeId } : {}) }, at: { to: 'window', windowId: MAIN_WINDOW } })
    await type(id, `printf '%s%s\\n' TOK= "$CATE_TOKEN"`)
    await press(id, 'enter')
    let token: string | undefined
    await until(async () => (token = /TOK=([A-Za-z0-9_-]{20,})/.exec(await screen(id))?.[1]), 'the shell')
    const env = envOutsideCate()
    return {
      ...env,
      PATH: `${path.join(daemon.paths.terminalCli, 'panels', id)}${path.delimiter}${env.PATH}`,
      CATE_SOCKET: daemon.endpoint,
      CATE_TOKEN: token,
    }
  }
  const op = (panelId: string, value: unknown) => createCapabilityProxy(client, sessionCapability).op({ panelId, op: value })
  const panel = async (panelId: string) => {
    for await (const event of createCapabilityProxy(client, documentCapability).subscribe({})) if (event.kind === 'doc') return event.doc.panels[panelId]
    throw new Error('the document did not arrive')
  }
  return { daemon, client, apply, op, panel, shell, screen, type, press }
}
