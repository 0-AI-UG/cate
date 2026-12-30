// The terminal service end to end: a runtime serving the `process` capability,
// clients on their own connections binding headless xterms to one PTY.

import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { Terminal } from '@xterm/headless'
import { createMemoryPortPair, isRpcError, RpcError, type ChannelEvent, type DeviceInfo } from '@kernel/rpc/contract'
import { RpcServer } from '@kernel/rpc/runtime'
import { RpcClient, createCapabilityProxy } from '@kernel/rpc/client'
import { createLogger } from '@kernel/log/contract'
import { createLifecycleBus } from '@kernel/lifecycle/contract'
import { processCapability, applyStatusChange, type TerminalHolder, type TerminalStatuses, type TerminalStatusChange } from './contract'
import {
  createCateCliRuntime,
  createTerminalService,
  processCapabilityImpl,
  type PtyProcess,
  type PtySpawner,
  type TerminalService,
  type TerminalServiceDeps,
} from './runtime'
import type { ProcessScanner, ProcTree } from './runtime/procScan'
import { bindTerminal, type TerminalBinding } from './client'

class FakePty implements PtyProcess {
  static nextPid = 1000
  readonly pid = FakePty.nextPid++
  readonly process = 'zsh'
  written: string[] = []
  sizes: Array<[number, number]> = []
  paused = false
  killed = false
  private dataListeners: Array<(d: string) => void> = []
  private exitListeners: Array<(e: { exitCode: number }) => void> = []
  constructor(readonly file: string, readonly args: string[], readonly options: Parameters<PtySpawner>[2]) {}
  onData(l: (d: string) => void) { this.dataListeners.push(l) }
  onExit(l: (e: { exitCode: number }) => void) { this.exitListeners.push(l) }
  write(data: string) { this.written.push(data) }
  resize(cols: number, rows: number) { this.sizes.push([cols, rows]) }
  kill() { this.killed = true; this.exit(0) }
  pause() { this.paused = true }
  resume() { this.paused = false }
  emit(data: string) { for (const l of this.dataListeners) l(data) }
  exit(exitCode: number) { for (const l of this.exitListeners) l({ exitCode }) }
}

const tmpDirs: string[] = []
const services: TerminalService[] = []

afterEach(() => {
  for (const s of services.splice(0)) s.shutdown()
  for (const d of tmpDirs.splice(0)) fs.rmSync(d, { recursive: true, force: true })
})

const tick = () => new Promise<void>((r) => setTimeout(r, 0))

async function until(check: () => boolean, ms = 2000): Promise<void> {
  const start = Date.now()
  while (!check()) {
    if (Date.now() - start > ms) throw new Error('timed out')
    await new Promise((r) => setTimeout(r, 5))
  }
}

function setup(overrides: Partial<TerminalServiceDeps> = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'cate-term-'))
  tmpDirs.push(dir)
  const ptys: FakePty[] = []
  const trust = { trusted: true, isTrusted: () => trust.trusted, requireTrusted: () => { if (!trust.trusted) throw new RpcError('untrusted') } }
  const service = createTerminalService({
    root: dir,
    logDir: path.join(dir, 'terminal-logs'),
    trust,
    settings: {
      getAll: () => ({ defaultShellPath: '' }),
      subscribe: () => () => {},
    },
    log: createLogger('terminal-test'),
    env: () => ({ PATH: '/usr/bin', HOME: '/home/u', ELECTRON_RUN_AS_NODE: '1' }),
    spawnPty: (file, args, options) => {
      const pty = new FakePty(file, args, options)
      ptys.push(pty)
      return pty
    },
    resolveShell: () => ({ path: '/bin/zsh', args: ['-l'] }),
    ...overrides,
  })
  services.push(service)
  const server = new RpcServer({ version: '1.0.0', lifecycle: createLifecycleBus() })
  server.register(processCapability, processCapabilityImpl(service))
  let clients = 0
  const connect = async (device: DeviceInfo = { name: 'test', publicKey: 'fp' }) => {
    const client = new RpcClient({
      version: '1.0.0',
      identity: { client: { clientId: `c${++clients}`, device, features: [] } },
    })
    const [serverPort, clientPort] = createMemoryPortPair()
    server.serve(serverPort)
    await client.attach(clientPort)
    return createCapabilityProxy(client, processCapability)
  }
  return { service, ptys, trust, dir, connect }
}

function screenText(term: Terminal): string {
  const buffer = term.buffer.active
  const lines: string[] = []
  for (let i = 0; i < buffer.length; i++) lines.push(buffer.getLine(i)?.translateToString(true) ?? '')
  while (lines.length && lines[lines.length - 1] === '') lines.pop()
  return lines.join('\n')
}

const flushed = (term: Terminal) => new Promise<void>((r) => term.write('', r))

async function viewer(proc: Awaited<ReturnType<ReturnType<typeof setup>['connect']>>, id: string, cols = 80, rows = 24) {
  const term = new Terminal({ cols, rows, allowProposedApi: true })
  const binding = bindTerminal({ terminal: term, process: proc, id })
  await until(() => binding.viewer !== null)
  return { term, binding }
}

describe('terminal service', () => {
  it('continues an exited command with its screen and fitted grid in a fresh shell', async () => {
    const { service, ptys } = setup()
    const first = await service.spawn({ cols: 80, rows: 24, panelId: 'p1', launch: { kind: 'command', params: { executable: 'agent', args: ['task'] } } })
    expect(first.command).toBe(true)
    const unbind = service.attach({ id: first.id }, { emit: (event) => { if (event.kind === 'screen') service.fit({ id: first.id, viewer: event.viewer, cols: 100, rows: 30 }) }, bytes: () => true, drain: async () => {}, onInput: () => {}, end: () => {} })
    unbind()
    ptys[0].emit('agent failed\r\n\x1b[?1049h\x1b[?1000h\x1b[?2004hTUI')
    ptys[0].exit(1)
    const second = await service.spawn({ cols: 80, rows: 24, panelId: 'p1', continueFrom: first.id })
    expect(second.command).toBeUndefined()
    expect(ptys[1].file).toBe('/bin/zsh')
    expect(ptys[1].options).toMatchObject({ cols: 100, rows: 30 })
    expect(service.statuses()[first.id]).toBeUndefined()
    ptys[1].emit('shell ready\r\n')
    await until(() => service.statuses()[second.id].alive)
    const screen = await service.read(second.id)
    expect(screen.text).toContain('agent failed')
    expect(screen.text).toContain('shell ready')
    expect(screen.alt).toBe(false)
    service.write(second.id, '\x03')
    expect(ptys[1].written).toEqual(['\x03'])
  })

  it('refuses to continue a live PTY or one belonging to another panel', async () => {
    const { service, ptys } = setup()
    const first = await service.spawn({ cols: 80, rows: 24, panelId: 'p1' })
    await expect(service.spawn({ cols: 80, rows: 24, panelId: 'p1', continueFrom: first.id })).rejects.toMatchObject({ code: 'rejected' })
    ptys[0].exit(0)
    await expect(service.spawn({ cols: 80, rows: 24, panelId: 'p2', continueFrom: first.id })).rejects.toMatchObject({ code: 'rejected' })
    expect(ptys).toHaveLength(1)
  })

  it('fans output out to two viewers of one PTY', async () => {
    const { ptys, connect } = setup()
    const a = await connect()
    const b = await connect()
    const { id } = await a.spawn({ cols: 80, rows: 24 })
    const va = await viewer(a, id)
    const vb = await viewer(b, id)
    ptys[0].emit('hello\r\n')
    ptys[0].emit('\x1b[31mworld\x1b[0m')
    await until(() => screenText(va.term).includes('world') && screenText(vb.term).includes('world'))
    expect(screenText(va.term)).toBe('hello\nworld')
    expect(screenText(vb.term)).toBe('hello\nworld')
    va.binding.dispose()
    vb.binding.dispose()
  })

  it('gives a late viewer the screen, then the live stream, without loss or repeats', async () => {
    const { service, ptys, connect } = setup()
    const a = await connect()
    const { id } = await a.spawn({ cols: 80, rows: 24 })
    for (let i = 0; i < 50; i++) ptys[0].emit(`line ${i}\r\n`)
    await service.read(id)
    // Written but not yet parsed by the headless screen at attach time.
    ptys[0].emit('pending one\r\n')
    ptys[0].emit('pending two\r\n')
    const late = await connect()
    const v = await viewer(late, id)
    for (let i = 50; i < 60; i++) ptys[0].emit(`line ${i}\r\n`)
    const expected = [...Array.from({ length: 50 }, (_, i) => `line ${i}`), 'pending one', 'pending two', ...Array.from({ length: 10 }, (_, i) => `line ${i + 50}`)].join('\n')
    await until(() => screenText(v.term).includes('line 59'))
    await flushed(v.term)
    expect(screenText(v.term)).toBe(expected)
    expect((await service.read(id)).text).toBe(expected)
    v.binding.dispose()
  })

  it('disables mouse tracking in both viewers when one attaches during the reset', async () => {
    const { service, ptys, connect } = setup()
    const first = await connect()
    const { id } = await first.spawn({ cols: 80, rows: 24 })
    const existing = await viewer(first, id)
    let late: typeof existing | undefined
    try {
      ptys[0].emit('\x1b[?1003h')
      await until(() => existing.term.modes.mouseTrackingMode === 'any')
      ptys[0].emit('\x1b[?100')
      await service.read(id)

      const attached = await viewer(await connect(), id)
      late = attached
      await flushed(attached.term)
      expect(attached.term.modes.mouseTrackingMode).toBe('any')

      ptys[0].emit('3lshell prompt')
      await until(() => screenText(attached.term).includes('shell prompt'))
      expect(attached.term.modes.mouseTrackingMode).toBe('none')
      await until(() => existing.term.modes.mouseTrackingMode === 'none')
      expect(screenText(attached.term)).toBe(screenText(existing.term))
      expect(screenText(attached.term)).toBe('shell prompt')
    } finally {
      late?.binding.dispose()
      late?.term.dispose()
      existing.binding.dispose()
      existing.term.dispose()
    }
  })

  it('sends input from every viewer and the write function to the same PTY', async () => {
    const { ptys, connect, service } = setup()
    const a = await connect()
    const b = await connect()
    const { id } = await a.spawn({ cols: 80, rows: 24 })
    const va = await viewer(a, id)
    const vb = await viewer(b, id)
    va.term.input('ls\r')
    await until(() => ptys[0].written.join('') === 'ls\r')
    vb.term.input('pwd ü\r')
    await until(() => ptys[0].written.join('') === 'ls\rpwd ü\r')
    service.write(id, 'exit\r')
    expect(ptys[0].written.join('')).toBe('ls\rpwd ü\rexit\r')
    va.binding.dispose()
    vb.binding.dispose()
  })

  describe('one size for several screens', () => {
    /** Two screens of different sizes on one PTY, as the views see it. */
    async function screens() {
      const context = setup()
      const id = (await (await context.connect()).spawn({ cols: 80, rows: 24 })).id
      const open = async (device?: DeviceInfo) => {
        const state = { size: '', heldBy: null as TerminalHolder | null }
        const term = new Terminal({ cols: 80, rows: 24, allowProposedApi: true })
        const binding = bindTerminal({
          terminal: term, process: await context.connect(device), id,
          onSize: ({ cols, rows }) => { state.size = `${cols}x${rows}` },
          onHeld: (holder) => { state.heldBy = holder },
        })
        await until(() => binding.viewer !== null)
        const want = (cols: number, rows: number) => binding.want({ cols, rows })
        return { state, binding, want }
      }
      const sizes = () => context.ptys[0].sizes.map(([cols, rows]) => `${cols}x${rows}`)
      /** Everything sent before this has been served: one connection keeps its order. */
      const probe = await context.connect()
      const settle = async () => { for (let i = 0; i < 3; i++) await probe.read({ id }) }
      return { ...context, id, open, sizes, settle }
    }

    it('names the holding device and says whether it is a phone', async () => {
      const { open } = await screens()
      const phone = await open({ name: 'Pocket', publicKey: 'fp2', kind: 'phone' })
      phone.want(46, 70)
      await until(() => phone.state.size === '46x70')
      const desk = await open({ name: 'Desk', publicKey: 'fp3' })
      desk.want(100, 30)
      await until(() => desk.state.heldBy !== null)
      expect(desk.state.heldBy).toEqual({ name: 'Pocket', kind: 'phone' })
    })

    it('gives a screen alone on it the size it wants', async () => {
      const { open, sizes, settle } = await screens()
      const desk = await open()
      desk.want(100, 30)
      await until(() => desk.state.size === '100x30')
      expect(sizes()).toEqual(['100x30'])
    })

    it('leaves it with the screen that holds it, and tells the other who has it', async () => {
      const { open, sizes, settle } = await screens()
      const desk = await open()
      desk.want(100, 30)
      await until(() => desk.state.size === '100x30')
      const phone = await open()
      phone.want(46, 70)
      await until(() => phone.state.heldBy !== null)
      await settle()
      expect(sizes()).toEqual(['100x30'])
      expect(desk.state.heldBy).toBeNull()
    })

    it('moves it only when the person takes it, and the screen left behind does not take it back', async () => {
      const { open, sizes, settle } = await screens()
      const desk = await open()
      desk.want(100, 30)
      await until(() => desk.state.size === '100x30')
      const phone = await open()
      phone.want(46, 70)
      await until(() => phone.state.heldBy !== null)
      phone.binding.take()
      await until(() => desk.state.heldBy !== null && phone.state.heldBy === null)
      await settle()
      expect(sizes()).toEqual(['100x30', '46x70'])
    })

    it('never gets in the way of two screens of the same size', async () => {
      const { open, sizes, settle } = await screens()
      const desk = await open()
      desk.want(100, 30)
      const other = await open()
      other.want(100, 30)
      await until(() => other.state.size === '100x30')
      await settle()
      expect([desk.state.heldBy, other.state.heldBy]).toEqual([null, null])
      // Their shared panel resized: both want the new grid and one gives it.
      desk.want(120, 40)
      other.want(120, 40)
      await until(() => desk.state.size === '120x40' && other.state.size === '120x40')
      await until(() => desk.state.heldBy === null && other.state.heldBy === null)
      expect(sizes()).toEqual(['100x30', '120x40'])
    })

    it('goes back to the screen still looking once the holder leaves or hides', async () => {
      const { open, sizes, settle } = await screens()
      const desk = await open()
      desk.want(100, 30)
      await until(() => desk.state.size === '100x30')
      const phone = await open()
      phone.want(46, 70)
      await until(() => phone.state.heldBy !== null)
      desk.binding.show(false)
      await until(() => phone.state.size === '46x70' && phone.state.heldBy === null)
      desk.binding.show(true)
      await until(() => desk.state.heldBy !== null)
      phone.binding.dispose()
      await until(() => desk.state.size === '100x30' && desk.state.heldBy === null)
      expect(sizes()).toEqual(['100x30', '46x70', '100x30'])
    })

    it('rejects a size no terminal has', async () => {
      const { service, id } = await screens()
      expect(() => service.fit({ id, viewer: 'v0', cols: 0, rows: 25 })).toThrow()
    })
  })

  it('applies env contributors at spawn, including the cate CLI', async () => {
    const binDir = fs.mkdtempSync(path.join(os.tmpdir(), 'cate-bin-'))
    tmpDirs.push(binDir)
    const { service, ptys, connect } = setup()
    const minted: string[] = []
    const cli = createCateCliRuntime({
      socketPath: '/data/runtime.sock',
      launcherDir: binDir,
      nodePath: process.execPath,
      cliPath: '/install/cate/dist/cli.cjs',
      mintToken: (panelId) => { minted.push(panelId); return `tok-${panelId}` },
      revokeToken: () => {},
    })
    service.registerEnvContributor(cli.envForTerminal)
    service.onExit(cli.forgetTerminal)
    service.registerEnvContributor((spawn) => ({ CATE_TERMINAL_ID: spawn.terminalId, SEEN_PATH: spawn.env.PATH }))
    service.registerEnvContributor(() => { throw new Error('broken contributor') })
    const proc = await connect()
    const { id } = await proc.spawn({ cols: 80, rows: 24, panelId: 'panel-1' })
    const env = ptys[0].options.env
    expect(env.CATE_SOCKET).toBe('/data/runtime.sock')
    expect(env.CATE_TOKEN).toBe('tok-panel-1')
    expect(env.PATH).toBe(`${path.join(binDir, 'panels', 'panel-1')}${path.delimiter}/usr/bin`)
    expect(env.SEEN_PATH).toBe(env.PATH)
    expect(env.CATE_TERMINAL_ID).toBe(id)
    expect(env.HOME).toBe('/home/u')
    expect(env.ELECTRON_RUN_AS_NODE).toBeUndefined()
    expect(env.FORCE_HYPERLINK).toBe('1')
    expect(minted).toEqual(['panel-1'])
  })

  it('refuses to run anything in an untrusted workspace', async () => {
    const { ptys, trust, connect, service } = setup()
    const proc = await connect()
    const { id } = await proc.spawn({ cols: 80, rows: 24 })
    trust.trusted = false
    await expect(proc.spawn({ cols: 80, rows: 24 })).rejects.toSatisfy((e: unknown) => isRpcError(e, 'untrusted'))
    expect(() => service.write(id, 'rm -rf ~\r')).toThrow(expect.objectContaining({ code: 'untrusted' }))
    expect(ptys).toHaveLength(1)
    expect(ptys[0].written).toEqual([])
  })

  it('reads the headless buffer, the last lines when asked', async () => {
    const { ptys, connect } = setup()
    const proc = await connect()
    const { id } = await proc.spawn({ cols: 40, rows: 5 })
    ptys[0].emit('one\r\ntwo\r\nthree\r\n')
    await expect(proc.read({ id })).resolves.toEqual({ alt: false, text: 'one\ntwo\nthree' })
    await expect(proc.read({ id, lines: 2 })).resolves.toEqual({ alt: false, text: 'two\nthree' })
    ptys[0].emit('\x1b[?1049h\x1b[Hfull screen')
    await expect(proc.read({ id })).resolves.toMatchObject({ alt: true, text: 'full screen' })
    await expect(proc.read({ id: 'nope' })).rejects.toSatisfy((e: unknown) => isRpcError(e, 'gone'))
  })

  it('finds the links on a viewer\'s row, counted from the end, whatever scrollback the viewer keeps', async () => {
    const { ptys, connect, dir } = setup()
    fs.mkdirSync(path.join(dir, 'src'))
    fs.writeFileSync(path.join(dir, 'src', 'a.ts'), '')
    const proc = await connect()
    const { id } = await proc.spawn({ cols: 30, rows: 4 })
    ptys[0].emit(Array.from({ length: 40 }, (_, i) => `line${i}`).join('\r\n') + '\r\nsee src/a.ts:2 and src/b.ts\r\nok')
    const term = new Terminal({ cols: 30, rows: 4, scrollback: 5, allowProposedApi: true })
    const binding = bindTerminal({ terminal: term, process: proc, id, scrollback: 5 })
    await until(() => screenText(term).endsWith('ok'))
    await flushed(term)
    const buffer = term.buffer.active
    const y = Array.from({ length: buffer.length }, (_, i) => buffer.getLine(i)!.translateToString(true)).indexOf('see src/a.ts:2 and src/b.ts')
    const row = buffer.length - 1 - y
    await expect(proc.links({ id, row, text: 'see src/a.ts:2 and src/b.ts' })).resolves.toEqual([
      { target: { kind: 'file', path: path.join(dir, 'src', 'a.ts'), line: 2 }, text: 'src/a.ts:2', start: { x: 4, row }, end: { x: 14, row } },
    ])
    // A view showing something else on that row gets nothing.
    await expect(proc.links({ id, row, text: 'line39' })).resolves.toEqual([])
    binding.dispose()
    term.dispose()
  })

  it('runs launch intents at spawn', async () => {
    const { service, ptys, connect } = setup()
    service.registerLaunchIntent('agent', (params) => ({ command: { executable: 'claude', args: [String((params as { prompt: string }).prompt)] } }))
    const proc = await connect()
    await proc.spawn({ cols: 80, rows: 24, launch: { kind: 'input', params: { text: 'claude --resume abc' } } })
    expect(ptys[0].file).toBe('/bin/zsh')
    expect(ptys[0].written).toEqual(['claude --resume abc\r'])
    const run = await proc.spawn({ cols: 80, rows: 24, launch: { kind: 'agent', params: { prompt: 'fix it' } } })
    expect([ptys[1].file, ptys[1].args]).toEqual(['claude', ['fix it']])
    expect(run.shell).toBe('claude')
    await expect(proc.spawn({ cols: 80, rows: 24, launch: { kind: 'nope' } })).rejects.toSatisfy((e: unknown) => isRpcError(e, 'rejected'))
  })

  it('ends attaches on exit and keeps the screen readable', async () => {
    const { ptys, connect } = setup()
    const proc = await connect()
    const { id } = await proc.spawn({ cols: 80, rows: 24 })
    const exits: number[] = []
    const term = new Terminal({ cols: 80, rows: 24, allowProposedApi: true })
    const binding = bindTerminal({ terminal: term, process: proc, id, onExit: (code) => exits.push(code) })
    await until(() => binding.viewer !== null)
    ptys[0].emit('bye')
    ptys[0].exit(3)
    await until(() => exits.length === 1)
    expect(exits).toEqual([3])
    await expect(proc.read({ id })).resolves.toMatchObject({ text: 'bye' })
    // A viewer attaching afterwards gets the screen and the exit.
    const late = bindTerminal({ terminal: new Terminal({ cols: 80, rows: 24, allowProposedApi: true }), process: proc, id, onExit: (code) => exits.push(code) })
    await until(() => exits.length === 2)
    binding.dispose()
    late.dispose()
  })

  it('publishes statuses and reports busy from the activity scan', async () => {
    const trees: ProcTree[] = []
    const scanner: ProcessScanner = {
      tree: async () => trees.at(-1) ?? { nameByPid: new Map(), childrenByPid: new Map() },
      cwd: async () => '/work/sub',
    }
    const { service, ptys, connect } = setup({ scanner })
    const proc = await connect()
    const sub = proc.statuses()
    let statuses: TerminalStatuses = {}
    sub.onEvent((event: ChannelEvent<TerminalStatuses, TerminalStatusChange>) => {
      statuses = event.kind === 'snapshot' ? event.snapshot : applyStatusChange(statuses, event.change)
    })
    const { id } = await proc.spawn({ cols: 80, rows: 24, panelId: 'p1' })
    await until(() => statuses[id]?.alive === true)
    expect(service.busy()).toBe(false)
    const pid = ptys[0].pid
    trees.push({ nameByPid: new Map([[pid, 'zsh'], [pid + 1, 'vite']]), childrenByPid: new Map([[pid, [pid + 1]]]) })
    await service.scan()
    expect(service.busy()).toBe(true)
    await until(() => statuses[id]?.activity.type === 'running')
    expect(statuses[id]).toMatchObject({ panelId: 'p1', cwd: '/work/sub', activity: { type: 'running', processName: 'vite' } })
    await proc.close({ id })
    await until(() => !(id in statuses))
    expect(service.busy()).toBe(false)
    sub.cancel()
  })

  it('a fresh look at activity does not settle for a scan already under way', async () => {
    const idle: ProcTree = { nameByPid: new Map(), childrenByPid: new Map() }
    const reads: Array<(tree: ProcTree) => void> = []
    const { service, ptys, connect } = setup({ scanner: { tree: () => new Promise((resolve) => { reads.push(resolve) }), cwd: async () => null } })
    await (await connect()).spawn({ cols: 80, rows: 24, panelId: 'p1' })
    const early = service.scan()
    const fresh = Promise.all([service.refreshActivity(), service.refreshActivity()])
    reads[0](idle)
    await early
    await until(() => reads.length === 2)
    expect(service.busy()).toBe(false)
    const pid = ptys[0].pid
    reads[1]({ nameByPid: new Map([[pid, 'zsh'], [pid + 1, 'vite']]), childrenByPid: new Map([[pid, [pid + 1]]]) })
    await fresh
    expect(service.busy()).toBe(true)
    expect(reads).toHaveLength(2)
  })

  it('scans every second only while a viewer is attended and a terminal does I/O, and counts scans and spawns', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
    try {
      let attended = true
      const counts: string[] = []
      const scanner: ProcessScanner = {
        tree: async () => ({ nameByPid: new Map(), childrenByPid: new Map() }),
        cwd: async () => null,
        cwds: async () => new Map(),
      }
      const { service } = setup({ scanner, attended: () => attended, countPerf: (name) => counts.push(name) })
      const { id } = await service.spawn({ cols: 80, rows: 24 })
      service.attach({ id }, { emit: () => {}, bytes: () => true, drain: async () => {}, onInput: () => {}, end: () => {} })
      const scansOver = async (seconds: number, typing = false) => {
        counts.length = 0
        for (let i = 0; i < seconds; i++) {
          if (typing) service.write(id, 'x')
          vi.advanceTimersByTime(1000)
          await tick()
        }
        return counts.filter((name) => name === 'activityScan').length
      }
      expect(await scansOver(10, true)).toBe(10)
      // Attended but quiet, and what runs is not known: only the 5 s safety scan.
      expect(await scansOver(10)).toBe(2)
      attended = false
      expect(await scansOver(10, true)).toBe(2)
    } finally {
      vi.useRealTimers()
    }
  })

  it('stops scanning a quiet shell at its prompt but for every 30 s, and looks again at once after input', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
    try {
      const counts: string[] = []
      let child = false
      const { service, ptys } = setup({
        scanner: {
          tree: async () => ({ nameByPid: new Map([[ptys[0].pid, '-zsh'], [1, 'sleep']]), childrenByPid: new Map(child ? [[ptys[0].pid, [1]]] : []) }),
          cwd: async () => null,
          cwds: async () => new Map(),
        },
        countPerf: (name) => counts.push(name),
      })
      const { id } = await service.spawn({ cols: 80, rows: 24 })
      service.attach({ id }, { emit: () => {}, bytes: () => true, drain: async () => {}, onInput: () => {}, end: () => {} })
      const scansOver = async (seconds: number) => {
        counts.length = 0
        for (let i = 0; i < seconds; i++) { vi.advanceTimersByTime(1000); await tick() }
        return counts.filter((name) => name === 'activityScan').length
      }
      await scansOver(30)
      expect(await scansOver(60)).toBe(2)
      service.write(id, 'sleep 100\r')
      child = true
      await scansOver(1)
      expect(service.busy()).toBe(true)
      // A program can end or change without a word: back to every 5 s.
      expect(await scansOver(30)).toBe(6)
    } finally {
      vi.useRealTimers()
    }
  })

  it('does not count a viewer that is off screen as watching', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
    try {
      const counts: string[] = []
      const { service } = setup({ scanner: { tree: async () => ({ nameByPid: new Map(), childrenByPid: new Map() }), cwd: async () => null }, countPerf: (name) => counts.push(name) })
      const { id } = await service.spawn({ cols: 80, rows: 24 })
      let viewer = ''
      service.attach({ id }, { emit: (event) => { if (event.kind === 'screen') viewer = event.viewer }, bytes: () => true, drain: async () => {}, onInput: () => {}, end: () => {} })
      const scans = async () => {
        counts.length = 0
        for (let i = 0; i < 10; i++) { service.write(id, 'x'); vi.advanceTimersByTime(1000); await tick() }
        return counts.filter((name) => name === 'activityScan').length
      }
      service.show(id, viewer, false)
      expect(await scans()).toBe(2)
      service.show(id, viewer, true)
      expect(await scans()).toBe(10)
    } finally {
      vi.useRealTimers()
    }
  })

  it('holds the PTY for a viewer that falls behind, and drops it if it stays behind', async () => {
    const { service, ptys } = setup()
    const { id } = await service.spawn({ cols: 80, rows: 24 })
    let drained!: () => void
    const ends: unknown[] = []
    const slow = {
      emit: () => {},
      bytes: () => false,
      drain: () => new Promise<void>((r) => { drained = r }),
      onInput: () => {},
      end: (r: unknown) => ends.push(r),
    }
    service.attach({ id }, slow)
    ptys[0].emit('a lot')
    expect(ptys[0].paused).toBe(true)
    drained()
    await tick()
    expect(ptys[0].paused).toBe(false)
    vi.useFakeTimers()
    try {
      ptys[0].emit('more')
      expect(ptys[0].paused).toBe(true)
      vi.advanceTimersByTime(5_000)
      expect(ptys[0].paused).toBe(false)
      expect(ends).toEqual([{ reason: 'lagged' }])
      expect(service.statuses()[id].viewers).toBe(0)
    } finally {
      vi.useRealTimers()
    }
  })

  it.each(['scrollback', 'log'])('clears restored TUI input modes before a fresh shell (%s)', async (source) => {
    const { service, dir, connect } = setup()
    const logDir = path.join(dir, 'terminal-logs')
    fs.mkdirSync(logDir, { recursive: true })
    // A saved Codex screen can retain all-motion mouse reporting without
    // SGR encoding. Its coordinate bytes become zsh editing commands/text.
    fs.writeFileSync(path.join(logDir, `p1.${source}`),
      'old shell history\r\n\x1b[?1049hCodex screen\x1b[?1003h\x1b[?1004h\x1b[?2004h\x1b[?1h\x1b=')
    const proc = await connect()
    const { id } = await proc.spawn({ cols: 80, rows: 24, panelId: 'p1', restore: true })
    const v = await viewer(proc, id)
    try {
      await service.read(id)
      await flushed(v.term)
      expect(v.term.modes.mouseTrackingMode).toBe('none')
      expect(v.term.modes.sendFocusMode).toBe(false)
      expect(v.term.modes.bracketedPasteMode).toBe(false)
      expect(v.term.modes.applicationCursorKeysMode).toBe(false)
      expect(v.term.modes.applicationKeypadMode).toBe(false)
      expect(v.term.buffer.active.type).toBe('normal')
      expect(screenText(v.term)).toContain('old shell history')
      expect(screenText(v.term)).toContain('--- restored session ---')
    } finally { v.binding.dispose(); v.term.dispose() }
  })

  it('restores a panel\'s saved screen above a fresh shell', async () => {
    const { service, ptys, connect } = setup()
    const proc = await connect()
    const first = await proc.spawn({ cols: 80, rows: 24, panelId: 'p1' })
    ptys[0].emit('before restart\r\n')
    service.shutdown()
    expect(fs.existsSync(path.join(tmpDirs[0], 'terminal-logs', 'p1.scrollback'))).toBe(true)
    const again = setup({ logDir: path.join(tmpDirs[0], 'terminal-logs') })
    const proc2 = await again.connect()
    const second = await proc2.spawn({ cols: 80, rows: 24, panelId: 'p1', restore: true })
    expect(second.id).not.toBe(first.id)
    const text = (await proc2.read({ id: second.id })).text
    expect(text).toContain('before restart')
    expect(text).toContain('--- restored session ---')
  })
})

describe('terminal service: ending terminals', () => {
  // node-pty reports the exit of a killed PTY later, not inside kill().
  class LatePty extends FakePty {
    kill() { this.killed = true; setTimeout(() => this.exit(0), 0) }
  }

  it('never signals more than the terminal it ends, whatever process id it has', async () => {
    const kill = vi.spyOn(process, 'kill').mockReturnValue(true)
    try {
      for (const pid of [0, 1]) {
        const { service } = setup({ spawnPty: (file, args, options) => Object.assign(new FakePty(file, args, options), { pid, kill() {} }) })
        await service.spawn({ cols: 80, rows: 24 })
        await service.shutdown()
      }
      expect(kill).not.toHaveBeenCalled()
    } finally {
      kill.mockRestore()
    }
  })

  it('tells exit observers once when a terminal is closed', async () => {
    const { service } = setup({ spawnPty: (file, args, options) => new LatePty(file, args, options) })
    const exits: string[] = []
    service.onExit((id) => exits.push(id))
    const { id } = await service.spawn({ cols: 80, rows: 24 })
    service.close(id)
    await new Promise((r) => setTimeout(r, 20))
    expect(exits).toEqual([id])
  })

  it('tells exit observers about a terminal whose spawn failed after the env contributors saw it', async () => {
    const { service } = setup({ spawnPty: () => { throw new Error('posix_spawnp failed') } })
    const seen: string[] = []
    service.registerEnvContributor((info) => { seen.push(info.terminalId) })
    const exits: string[] = []
    service.onExit((id) => exits.push(id))
    await expect(service.spawn({ cols: 80, rows: 24 })).rejects.toThrow('posix_spawnp failed')
    expect(exits).toEqual(seen)
  })

  it('leaves no process of a spawn that was under way when the service shut down', async () => {
    let loaded!: () => void
    const loading = new Promise<void>((resolve) => { loaded = resolve })
    const late: FakePty[] = []
    const { service } = setup({
      spawnPty: async (file, args, options) => {
        const pty = new FakePty(file, args, options)
        late.push(pty)
        await loading
        return pty
      },
    })
    const spawning = service.spawn({ cols: 80, rows: 24 })
    await until(() => late.length === 1)
    await service.shutdown()
    loaded()
    await expect(spawning).rejects.toMatchObject({ code: 'gone' })
    expect(late[0].killed).toBe(true)
    await expect(service.spawn({ cols: 80, rows: 24 })).rejects.toMatchObject({ code: 'gone' })
    expect(late).toHaveLength(1)
  })

  it('tells exit observers about a spawn refused by the trust re-check', async () => {
    const { service, trust } = setup()
    service.registerEnvContributor(() => { trust.trusted = false })
    const exits: string[] = []
    service.onExit((id) => exits.push(id))
    await expect(service.spawn({ cols: 80, rows: 24 })).rejects.toMatchObject({ code: 'untrusted' })
    expect(exits).toHaveLength(1)
  })
})

const posixIt = process.platform === 'win32' ? it.skip : it

describe('terminal service with node-pty', () => {
  posixIt('runs a launch command in a real PTY and reads its output', async () => {
    const { service, connect } = setup({ spawnPty: undefined })
    service.registerLaunchIntent('node', () => ({ command: { executable: process.execPath, args: ['-e', 'console.log("from " + "node")'] } }))
    const proc = await connect()
    const exited = new Promise<number>((resolve) => service.onExit((_id, code) => resolve(code)))
    const { id, shell } = await proc.spawn({ cols: 80, rows: 24, launch: { kind: 'node' } })
    expect(shell).toBe(process.execPath)
    expect(await exited).toBe(0)
    expect((await proc.read({ id })).text).toContain('from node')
  })

  // bash, which every POSIX runner has (zsh is missing on Linux CI).
  posixIt('shutdown ends the shell\'s background jobs too, as closing a window does', async () => {
    const { service, connect } = setup({ spawnPty: undefined, resolveShell: () => ({ path: '/bin/bash', args: ['-l'] }) })
    const proc = await connect()
    const { id } = await proc.spawn({ cols: 80, rows: 24 })
    service.write(id, 'sleep 600 & p=$! ; echo PID=$p\r')
    let pid = 0
    await until(() => { void proc.read({ id }).then((r) => { pid = Number(/PID=(\d+)/.exec(r.text)?.[1] ?? 0) }); return pid > 0 }, 10_000)
    const alive = () => { try { process.kill(pid, 0); return true } catch { return false } }
    expect(alive()).toBe(true)
    await service.shutdown()
    await until(() => !alive(), 3_000)
  }, 20_000)
})

// Keeps the binding type in the public surface under test.
export type { TerminalBinding }
