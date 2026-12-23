// End to end: a daemon composed with every module, in a temp HOME, driven by
// real RpcClients over the local socket.

import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import fs from 'node:fs'
import path from 'node:path'
import { execFile, execFileSync } from 'node:child_process'
import { promisify } from 'node:util'
import { build } from 'esbuild'
import { apiCapability } from '@kernel/api/contract'
import { RpcClient, createCapabilityProxy } from '@kernel/rpc/client'
import { framePortOver, type ChannelEvent } from '@kernel/rpc/contract'
import { createLifecycleBus } from '@kernel/lifecycle/contract'
import { createLogger, installLogSink } from '@kernel/log/contract'
import { dialLocal } from '@runtime/transports/node'
import { workspaceCapability } from '@workspace/lifecycle/contract'
import { vcsCapability } from '@workspace/repository/contract'
import { MAIN_WINDOW, documentCapability, type DocOp } from '@workspace/document/contract'
import { sessionCapability } from '@panels/framework/contract'
import { agentsCapability } from '@services/agents/contract'
import { notificationsCapability, type NotificationEvent } from '@workspace/notifications/contract'
import { serveWorkspace, type Daemon } from './entry'
import { RUNTIME_VERSION } from '@runtime/daemon/contract'

let tmp: string
let home: string
let root: string
let daemon: Daemon | undefined
const clients: RpcClient[] = []
const saved = { HOME: process.env.HOME, SHELL: process.env.SHELL }

beforeEach(() => {
  installLogSink(() => {})
  // Short paths: a Unix socket path must fit in ~104 bytes.
  tmp = fs.realpathSync(fs.mkdtempSync('/tmp/cate-w-'))
  home = path.join(tmp, 'h')
  root = path.join(tmp, 'w')
  fs.mkdirSync(home)
  fs.mkdirSync(root)
  process.env.HOME = home
  process.env.SHELL = '/bin/sh'
})

afterEach(async () => {
  for (const client of clients.splice(0)) client.close()
  await daemon?.stop({ kind: 'signal' })
  daemon = undefined
  process.env.HOME = saved.HOME
  process.env.SHELL = saved.SHELL
  installLogSink(null)
  // Async rm retries ENOTEMPTY (a late write); rmSync ignores maxRetries on Node 22.
  await fs.promises.rm(tmp, { recursive: true, force: true, maxRetries: 10 })
})

async function connect(endpoint: string, identity: ConstructorParameters<typeof RpcClient>[0]['identity']) {
  const client = new RpcClient({ version: RUNTIME_VERSION, identity })
  clients.push(client)
  await client.attach(framePortOver(await dialLocal(endpoint), 'stream'))
  return client
}

async function until<T>(read: () => Promise<T | undefined> | T | undefined, timeoutMs = 10_000): Promise<T> {
  const deadline = Date.now() + timeoutMs
  for (;;) {
    const value = await read()
    if (value !== undefined) return value
    if (Date.now() > deadline) throw new Error('timed out')
    await new Promise((r) => setTimeout(r, 50))
  }
}

describe.skipIf(process.platform === 'win32')('daemon workspace', () => {
  it('keeps the CLI working through a saved agent environment after the runtime is replaced', async () => {
    const oldInstall = path.join(tmp, 'old-install')
    const nextInstall = path.join(tmp, 'next-install')
    const cliIn = (install: string) => path.join(install, 'cate', 'dist', 'cli.cjs')
    await build({ entryPoints: ['src/cli/main.ts'], outfile: cliIn(oldInstall), platform: 'node', format: 'cjs', bundle: true })
    fs.mkdirSync(path.dirname(cliIn(nextInstall)), { recursive: true })
    fs.copyFileSync(cliIn(oldInstall), cliIn(nextInstall))
    const start = async (installDir: string) => {
      const result = await serveWorkspace({ root, home, installDir, lifecycle: createLifecycleBus(), log: createLogger('test') })
      if (result.kind !== 'serving') throw new Error('expected to serve')
      daemon = result.daemon
      return daemon
    }
    const old = await start(oldInstall)
    const client = await connect(old.endpoint, {
      client: { clientId: 'c1', device: { name: 'laptop', publicKey: 'fp' }, features: [] },
    })
    await createCapabilityProxy(client, workspaceCapability).setTrust({ trusted: true })
    await createCapabilityProxy(client, documentCapability).apply({ op: {
      kind: 'addPanel',
      record: { id: 'term-1', type: 'terminal', title: 'Terminal', fields: {} },
      at: { to: 'window', windowId: MAIN_WINDOW },
      opId: { clientId: 'c1', counter: 1 },
    } as DocOp })
    const api = createCapabilityProxy(client, apiCapability)
    await api.call({ method: 'cate.terminal.type', args: { panelId: 'term-1', text: `printf '%s%s\\n' TOK= "$CATE_TOKEN"` } })
    await api.call({ method: 'cate.terminal.press', args: { panelId: 'term-1', keys: 'enter' } })
    const token = await until(async () => {
      const read = await api.call({ method: 'cate.terminal.read', args: { panelId: 'term-1' } }) as { text: string }
      return /TOK=([A-Za-z0-9_-]{20,})/.exec(read.text)?.[1]
    })
    const env = {
      ...process.env,
      PATH: `${path.join(old.paths.terminalCli, 'panels', 'term-1')}${path.delimiter}${process.env.PATH}`,
      CATE_SOCKET: old.endpoint,
      CATE_TOKEN: token,
    }
    const cli = () => promisify(execFile)('/bin/sh', ['-c', 'cate version'], { env, timeout: 10_000 })
    const before = await cli()
    expect(before.stdout.trim()).toMatch(/^\d+$/)

    await old.stop({ kind: 'update', version: 'next', installDir: nextInstall })
    fs.rmSync(oldInstall, { recursive: true, force: true })
    const next = await start(nextInstall)
    await expect(connect(next.endpoint, { caller: { token } })).rejects.toThrow(/unknown or revoked/)
    // The same panel was restored. Replay its saved PATH and old token with
    // the real CLI and socket: the current launcher must supply a new token.
    expect((await cli()).stdout).toBe(before.stdout)
  }, 30_000)

  it('tells a client that connects later which unreadable file was reset, and where the old one went', async () => {
    const serve = async () => {
      const result = await serveWorkspace({ root, home, lifecycle: createLifecycleBus(), log: createLogger('test') })
      if (result.kind !== 'serving') throw new Error('expected to serve')
      return daemon = result.daemon
    }
    const first = await serve()
    await first.stop({ kind: 'signal' })
    fs.writeFileSync(first.paths.document, '{ not json')
    const second = await serve()

    const client = await connect(second.endpoint, {
      client: { clientId: 'late', device: { name: 'laptop', publicKey: 'fp' }, features: [] },
    })
    const heard: NotificationEvent[] = []
    createCapabilityProxy(client, notificationsCapability).events().onEvent((event) => { heard.push(event) })
    const warning = await until(() => heard.find((event) => event.kind === 'runtime.warning'))
    const backup = fs.readdirSync(path.dirname(second.paths.document))
      .find((name) => name.startsWith('document.json') && fs.readFileSync(path.join(path.dirname(second.paths.document), name), 'utf8') === '{ not json')
    expect(backup).toBeDefined()
    expect(warning.body).toContain(second.paths.document)
    expect(warning.body).toContain(backup)
  })

  it('a project opened through a symlink is the same workspace, and git works at the root it reports', async () => {
    execFileSync('git', ['init', '-q', '-b', 'trunk'], { cwd: root })
    fs.writeFileSync(path.join(root, 'new.txt'), 'x')
    const link = path.join(tmp, 'link')
    fs.symlinkSync(root, link)
    const result = await serveWorkspace({ root: link, home, lifecycle: createLifecycleBus(), log: createLogger('test') })
    if (result.kind !== 'serving') throw new Error('expected to serve')
    daemon = result.daemon
    expect((await serveWorkspace({ root, home, lifecycle: createLifecycleBus(), log: createLogger('test') })).kind).not.toBe('serving')
    const client = await connect(daemon.endpoint, { client: { clientId: 'c1', device: { name: 'laptop', publicKey: 'fp' }, features: [] } })
    const workspace = createCapabilityProxy(client, workspaceCapability)
    await workspace.setTrust({ trusted: true })
    const info = await workspace.info()
    expect(info.root).toBe(root)
    const status = await createCapabilityProxy(client, vcsCapability).readStatus({ cwd: info.root })
    expect(status.files.map((file) => file.path)).toEqual(['new.txt'])
  })

  it('serves the document, sessions and the cate API to clients and CLI callers', async () => {
    const result = await serveWorkspace({ root, home, lifecycle: createLifecycleBus(), log: createLogger('test') })
    if (result.kind !== 'serving') throw new Error('expected to serve')
    daemon = result.daemon
    const { endpoint } = daemon

    const client = await connect(endpoint, {
      client: { clientId: 'c1', device: { name: 'laptop', publicKey: 'fp' }, features: [] },
    })
    const workspace = createCapabilityProxy(client, workspaceCapability)
    const document = createCapabilityProxy(client, documentCapability)
    const session = createCapabilityProxy(client, sessionCapability)
    const api = createCapabilityProxy(client, apiCapability)

    expect((await workspace.getTrust()).trusted).toBe(false)
    await workspace.setTrust({ trusted: true })

    const docEvents: unknown[] = []
    const docSub = document.subscribe({})
    docSub.onEvent((event) => docEvents.push(event))
    await until(() => (docEvents.length > 0 ? true : undefined))
    expect(docEvents[0]).toMatchObject({ kind: 'doc', seq: 0 })

    const op = {
      kind: 'addPanel',
      record: { id: 'term-1', type: 'terminal', title: 'Terminal 1', fields: {} },
      at: { to: 'window', windowId: MAIN_WINDOW },
      opId: { clientId: 'c1', counter: 1 },
    } as DocOp
    await expect(document.apply({ op })).resolves.toMatchObject({ status: 'applied', seq: 1 })
    await until(() => (docEvents.some((e) => (e as { kind: string }).kind === 'op') ? true : undefined))

    // The session started a PTY; its snapshot says so.
    const sub = session.subscribe({ panelId: 'term-1' })
    let state: Record<string, unknown> = {}
    sub.onEvent((event) => {
      const e = event as ChannelEvent<Record<string, unknown>, Record<string, unknown>>
      state = e.kind === 'snapshot' ? e.snapshot : { ...state, ...e.change }
    })
    await until(() => (state.status === 'running' ? true : undefined))

    const list = await api.call({ method: 'cate.panel.list' }) as { panelId: string; type: string }[]
    expect(list).toEqual([expect.objectContaining({ panelId: 'term-1', type: 'terminal', title: 'Terminal 1' })])

    // The PTY's env carries a CLI token naming its panel.
    await api.call({ method: 'cate.terminal.type', args: { panelId: 'term-1', text: `printf '%s%s\\n' TOK= "$CATE_TOKEN"` } })
    await api.call({ method: 'cate.terminal.press', args: { panelId: 'term-1', keys: 'enter' } })
    const token = await until(async () => {
      const read = await api.call({ method: 'cate.terminal.read', args: { panelId: 'term-1' } }) as { text: string }
      return /TOK=([A-Za-z0-9_-]{20,})/.exec(read.text)?.[1]
    })

    const cli = await connect(endpoint, { caller: { token } })
    const cliApi = createCapabilityProxy(cli, apiCapability)
    await expect(cliApi.call({ method: 'cate.version' })).resolves.toEqual(expect.any(Number))
    // A caller reaches only the `api` capability.
    await expect(createCapabilityProxy(cli, workspaceCapability).getTrust()).rejects.toMatchObject({ code: 'rejected' })
    // Read access through the CLI is on by default.
    const rows = await cliApi.call({ method: 'cate.panel.list' }) as { panelId: string }[]
    expect(rows.map((row) => row.panelId)).toEqual(['term-1'])

    docSub.cancel()
    sub.cancel()
  }, 30_000)

  it('refuses a caller with an unknown token', async () => {
    const result = await serveWorkspace({ root, home, lifecycle: createLifecycleBus(), log: createLogger('test') })
    if (result.kind !== 'serving') throw new Error('expected to serve')
    daemon = result.daemon
    await expect(connect(daemon.endpoint, { caller: { token: 'nope' } })).rejects.toThrow()
  })
})
