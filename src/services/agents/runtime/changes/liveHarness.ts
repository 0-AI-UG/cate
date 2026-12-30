import { execFile, spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { mkdtemp, mkdir, realpath, readFile, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { createServer } from 'node:http'
import type { AddressInfo } from 'node:net'
import { expect } from 'vitest'
import { stripVTControlCharacters } from 'node:util'
import type { AgentId } from '../../contract'
import { createAgentHooks } from '../hooks/agentHooks'
import { createAgentChangesStore } from './store'
import { createGitHost } from '@workspace/repository/runtime'

export const LIVE_AGENT_CHANGES = process.env.CATE_LIVE_AGENT_CLIS === '1'

export async function terminateLiveProcessTree(pid: number | undefined): Promise<void> {
  if (!pid) return
  if (process.platform === 'win32') {
    return new Promise((resolve) => execFile('taskkill', ['/PID', String(pid), '/T', '/F'], { timeout: 5000 }, () => resolve()))
  }
  // Some CLIs start children in their own groups.
  // Snapshot ownership before killing the PTY, while parent links still exist.
  const descendants = await new Promise<number[]>((resolve) => {
    execFile('ps', ['-A', '-o', 'pid=,ppid='], { timeout: 5000 }, (error, stdout) => {
      if (error) { resolve([]); return }
      const processes = stdout.trim().split('\n').map((line) => line.trim().split(/\s+/).map(Number))
      const owned = new Set([pid])
      let previousSize = 0
      while (owned.size !== previousSize) {
        previousSize = owned.size
        for (const [child, parent] of processes) if (owned.has(parent)) owned.add(child)
      }
      resolve([...owned].filter((child) => child !== pid))
    })
  })
  try { process.kill(-pid, 'SIGKILL') } catch { /* Owned group already exited. */ }
  for (const child of descendants.reverse()) {
    try { process.kill(child, 'SIGKILL') } catch { /* Owned child already exited. */ }
  }
}

/** Real installed CLI, closed stdin, finite output and process lifetime. Never
 * logs the inherited environment or provider credentials. */
export function runLiveCli(binary: string, args: string[], options: { cwd: string; env: Record<string, string>; timeout?: number }): Promise<{ stdout: string; stderr: string }> {
  return new Promise((resolve, reject) => {
    const child = spawn(binary, args, {
      cwd: options.cwd, env: { ...options.env, PWD: options.cwd },
      // A separate POSIX group lets cleanup address only this invocation and
      // its descendants, including processes that keep inherited pipes open.
      detached: process.platform !== 'win32', stdio: 'pipe',
    })
    const stdout: Buffer[] = [], stderr: Buffer[] = []
    let bytes = 0
    let settled = false
    const finish = (error?: Error) => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      const complete = () => {
        child.stdout.destroy(); child.stderr.destroy(); child.stdin.destroy()
        const result = { stdout: Buffer.concat(stdout).toString('utf8'), stderr: Buffer.concat(stderr).toString('utf8') }
        if (error) reject(new Error(`${binary} failed (${error.message}): ${result.stderr.slice(-4000)}\n${result.stdout.slice(-4000)}`))
        else resolve(result)
      }
      void terminateLiveProcessTree(child.pid).then(complete)
    }
    const timer = setTimeout(() => finish(new Error('timeout')), options.timeout ?? 120_000)
    const collect = (target: Buffer[], chunk: Buffer) => {
      if (settled) return
      bytes += chunk.length
      if (bytes > 4 * 1024 * 1024) { finish(new Error('output exceeded 4 MiB')); return }
      target.push(chunk)
    }
    child.stdout.on('data', (chunk: Buffer) => collect(stdout, chunk))
    child.stderr.on('data', (chunk: Buffer) => collect(stderr, chunk))
    child.on('error', finish)
    child.on('close', (code, signal) => finish(code === 0 ? undefined : new Error(String(signal ?? code))))
    child.stdin.on('error', () => {}) // A CLI may exit before reading stdin.
    child.stdin.end()
  })
}

/** Some providers emit workspace hooks only in their real terminal UI, not
 * print mode. Callers explicitly recognize the one prompt they may approve;
 * this runner never auto-accepts trust, updates, or arbitrary tool requests. */
export async function runLiveTui(binary: string, args: string[], options: {
  cwd: string
  env: Record<string, string>
  timeout?: number
  /** Decode cursor movement/redraws when asserting on a real TUI response. */
  renderScreen?: boolean
  /** The PTY's size; 120x40 by default. */
  cols?: number
  rows?: number
  /** Every chunk of output, as the PTY wrote it. */
  onData?: (chunk: string) => void
  /** The PTY's input, for a caller that types on its own schedule, and its
   *  process (the CLI runs as the PTY's own program). */
  onSpawn?: (terminal: { write(data: string): void; pid: number }) => void
  complete: (screen: string) => boolean | Promise<boolean>
  respond?: (screen: string) => string | undefined
}): Promise<void> {
  const { spawn } = await import('node-pty')
  const cols = options.cols ?? 120
  const rows = options.rows ?? 40
  const rendered = options.renderScreen
    ? new (await import('@xterm/headless')).Terminal({ cols, rows, scrollback: 200, allowProposedApi: true })
    : undefined
  const screenText = () => rendered
    ? Array.from({ length: rendered.buffer.active.length }, (_, index) => rendered.buffer.active.getLine(index)?.translateToString(true) ?? '').join('\n')
    : stripVTControlCharacters(screen)
  // POSIX forkpty creates a session/process group owned by the returned pid.
  const terminal = spawn(binary, args, { cwd: options.cwd, env: { ...options.env, PWD: options.cwd }, name: 'xterm-256color', cols, rows })
  let screen = '', bytes = 0, exited = false
  const data = terminal.onData((chunk) => {
    bytes += Buffer.byteLength(chunk)
    screen = (screen + chunk).slice(-64 * 1024)
    rendered?.write(chunk)
    options.onData?.(chunk)
  })
  const exit = terminal.onExit(() => { exited = true })
  options.onSpawn?.({ write: (input) => { if (!exited) terminal.write(input) }, pid: terminal.pid })
  try {
    const deadline = Date.now() + (options.timeout ?? 120_000)
    while (true) {
      if (bytes > 4 * 1024 * 1024) throw new Error('output exceeded 4 MiB')
      if (await options.complete(screenText())) return
      if (exited) throw new Error('exited before the expected completion event')
      if (Date.now() >= deadline) throw new Error('timeout')
      const response = options.respond?.(screenText())
      if (response) terminal.write(response)
      await new Promise((resolve) => setTimeout(resolve, 100))
    }
  } catch (error) {
    throw new Error(`${binary} failed (${String(error)}): ${screenText().slice(-2000)}`)
  } finally {
    await terminateLiveProcessTree(terminal.pid)
    try { terminal.kill() } catch { /* Terminal already exited. */ }
    data.dispose(); exit.dispose()
    rendered?.dispose()
  }
}

/** Isolated repository and the actual production hook receiver/config/bridge.
 * This fixture never modifies a CLI's global configuration or supplies
 * synthetic tool events. `files` are there before its terminal opens. */
export async function createLiveChangeFixture(agentId: AgentId, baseEnv: Record<string, string>, files: Record<string, string> = {}) {
  // macOS's default TMPDIR can exhaust a daemon's Unix socket path limit.
  const directory = await realpath(await mkdtemp(path.join(process.platform === 'darwin' ? '/tmp' : os.tmpdir(), `cate-live-changes-${agentId}-`)))
  const cwd = path.join(directory, 'repo')
  const historyDir = path.join(directory, 'history')
  await mkdir(cwd)
  const { patchHistory } = createGitHost({ env: () => baseEnv, resolveDir: (dir) => dir ?? cwd, addCheckout: () => undefined, removeCheckout: () => undefined })
  const hooks = createAgentHooks({ hooksDir: path.join(directory, 'hooks'), changesDir: historyDir, patchHistory })
  const terminalId = `live-${agentId}-${randomUUID()}`
  const panelId = `panel-${terminalId}`
  const posts: Array<{ route: string; body: unknown }> = []
  const proxy = createServer((request, response) => {
    const chunks: Buffer[] = []
    request.on('data', (chunk: Buffer) => chunks.push(chunk))
    request.on('end', () => { void (async () => {
      try {
        const body = Buffer.concat(chunks).toString('utf8')
        posts.push({ route: request.url ?? '/', body: JSON.parse(body) })
        const endpoint = await hooks.endpoint()
        const result = await fetch(endpoint.url + (request.url ?? '/'), {
          method: request.method, headers: { 'content-type': 'application/json', authorization: request.headers.authorization ?? '' },
          body, signal: AbortSignal.timeout(10_000),
        })
        response.writeHead(result.status)
        response.end(await result.text())
      } catch { response.writeHead(502); response.end() }
    })() })
  })
  try {
    await runLiveCli('git', ['init', '-q'], { cwd, env: baseEnv })
    await writeFile(path.join(cwd, 'target.txt'), 'before\n')
    for (const [name, text] of Object.entries(files)) {
      await mkdir(path.dirname(path.join(cwd, name)), { recursive: true })
      await writeFile(path.join(cwd, name), text)
    }
    await runLiveCli('git', ['add', 'target.txt'], { cwd, env: baseEnv })
    await mkdir(path.join(directory, 'empty-git-hooks'))
    await runLiveCli('git', ['-c', 'user.name=Cate Live Test', '-c', 'user.email=cate-live@example.invalid', '-c', 'commit.gpgsign=false',
      '-c', `core.hooksPath=${path.join(directory, 'empty-git-hooks')}`, 'commit', '-qm', 'Fixture'], { cwd, env: baseEnv })
    hooks.registerChangeTerminal(terminalId, { cwd, panelId })
    await hooks.prepareWorkspace(cwd, { [agentId]: 'on' }, undefined, agentId)
    const env = await hooks.envForPty(terminalId, baseEnv, { [agentId]: 'on' }, cwd, undefined, agentId)
    await new Promise<void>((resolve) => proxy.listen(0, '127.0.0.1', resolve))
    env.CATE_HOOK_ENDPOINT = `http://127.0.0.1:${(proxy.address() as AddressInfo).port}`
    return {
      directory, cwd, env, hooks, historyDir, terminalId, panelId, posts,
      records: () => hooks.listChanges(cwd),
      /** The same history, read by a store that just opened it. */
      reopened: () => createAgentChangesStore(historyDir, undefined, patchHistory).list(cwd),
      run: (binary: string, args: string[], extraEnv: Record<string, string> = {}) => runLiveCli(binary, args, { cwd, env: { ...env, ...extraEnv } }),
      close: async () => {
        proxy.closeAllConnections()
        await new Promise<void>((resolve) => proxy.close(() => resolve()))
        hooks.dispose()
        if (process.env.CATE_LIVE_KEEP_FIXTURES === '1') {
          await writeFile(path.join(directory, 'hook-posts.json'), JSON.stringify(posts, null, 2), { mode: 0o600 })
          console.info(`[live agent changes] fixture retained: ${directory}`)
        }
        else await rm(directory, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 })
      },
    }
  } catch (error) {
    proxy.closeAllConnections()
    proxy.close()
    hooks.dispose()
    await rm(directory, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 })
    throw error
  }
}

export type LiveChangeFixture = Awaited<ReturnType<typeof createLiveChangeFixture>>

export async function assertCapturedEdit(fixture: LiveChangeFixture, agentId: AgentId): Promise<void> {
  expect(await readFile(path.join(fixture.cwd, 'target.txt'), 'utf8'), 'CLI performed the requested actual filesystem edit').toBe('after\n')
  const deadline = Date.now() + 5000
  let records = await fixture.records()
  while (!records.some((record) => record.files.some((file) => file.path === 'target.txt')) && Date.now() < deadline) {
    await new Promise((resolve) => setTimeout(resolve, 100))
    records = await fixture.records()
  }
  const record = records.find((entry) => entry.files.some((file) => file.path === 'target.txt'))
  expect(record, 'real CLI edit reached authenticated shipped hook ingestion').toBeDefined()
  expect(records, 'one native edit was captured exactly once').toHaveLength(1)
  expect(record!.files.map((file) => file.path), 'capture includes only the requested file').toEqual(['target.txt'])
  expect(record).toMatchObject({ agentId, terminalId: fixture.terminalId, panelId: fixture.panelId, cwd: fixture.cwd })
  expect(record!.sessionId).toBeTruthy()
  expect(record!.turnId).toBeTruthy()
  const file = record!.files.find((entry) => entry.path === 'target.txt')!
  expect(file.coverage, 'provider reported a usable edit rather than only a filename').not.toBe('unavailable')
  expect(file.hunks.flatMap((hunk) => hunk.lines).filter((line) => line.kind === 'delete').map((line) => line.text)).toEqual(['before'])
  expect(file.hunks.flatMap((hunk) => hunk.lines).filter((line) => line.kind === 'add').map((line) => line.text)).toEqual(['after'])
  expect(file).toMatchObject({ additions: 1, deletions: 1 })
  expect(await fixture.reopened(), 'captured edits survive a fresh store instance').toEqual(records)
}
