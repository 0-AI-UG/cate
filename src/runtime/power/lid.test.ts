import { spawn, type ChildProcess } from 'node:child_process'
import { EventEmitter } from 'node:events'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { createLid, createPowerService, linuxKeeper, LINUX_KEEPER, macKeeper, MAC_KEEPER, powershell, windowsKeeper, windowsKeeperScript } from './runtime'

/** A Mac that answers the commands the lid runs. */
function fakeMac({ lid = true, disabled = false, battery = "Now drawing from 'AC Power'\n 100%;", markers = [] as string[], keeperAlive = false } = {}) {
  const mac = { disabled, markers, prompts: [] as string[], answer: async (): Promise<void> => { mac.disabled = true } }
  const tokens: Array<ChildProcess & { killed: boolean }> = []
  const run = vi.fn(async (command: string, args: string[], signal?: AbortSignal) => {
    switch (path.basename(command)) {
      case 'ioreg': return lid ? '"AppleClamshellState" = No' : ''
      case 'ps': return keeperAlive ? 'sh -c … cate-lid 1' : ''
      case 'pmset': return args[1] === 'batt' ? battery : ` SleepDisabled\t\t${mac.disabled ? 1 : 0}\n`
      case 'osascript':
        mac.prompts.push(args.at(-2)!)
        await Promise.race([mac.answer(), new Promise((_, reject) => signal?.addEventListener('abort', () => reject(new Error('aborted'))))])
        return ''
      default: throw new Error(command)
    }
  })
  const spawnToken = () => {
    const token = Object.assign(new EventEmitter(), { pid: 77, killed: false, kill: () => { token.killed = true; return true } }) as unknown as ChildProcess & { killed: boolean }
    tokens.push(token)
    return token
  }
  const changed = vi.fn()
  const create = () => createLid({ changed, keeper: macKeeper({ run, spawn: spawnToken, markers: () => mac.markers, startMs: 0 }) })
  return { mac, tokens, run, create }
}
const ready = (lid: ReturnType<typeof createLid>, state: string) => vi.waitFor(() => expect(lid.state()).toBe(state))

describe('running with the lid closed', () => {
  it('is only offered by a machine that has a lid', async () => {
    await ready(fakeMac().create(), 'off')
    const mini = fakeMac({ lid: false })
    const lid = mini.create()
    await vi.waitFor(() => expect(mini.run).toHaveBeenCalled())
    expect(lid.state()).toBeNull()
    await expect(lid.hold()).rejects.toThrow('no lid')
    const linux = (devices: string) => linuxKeeper({ inputDevices: () => devices }).detect()
    expect(await linux('N: Name="Lid Switch"')).toBe('off')
    expect(await linux('N: Name="Power Button"')).toBeNull()
    const windows = (said: string) => windowsKeeper({ run: async () => said }).detect()
    expect(await windows('lid\r\n')).toBe('off')
    expect(await windows('')).toBeNull()
    expect(createLid({ changed: vi.fn(), keeper: null }).state()).toBeNull()
  })

  it('asks for the password once, and ends without asking', async () => {
    const { mac, tokens, create } = fakeMac()
    const lid = create()
    await ready(lid, 'off')
    const held = lid.hold()
    expect(lid.state()).toBe('asking')
    expect(await held).toBe(true)
    expect(lid.state()).toBe('on')
    lid.release()
    expect(lid.state()).toBe('off')
    expect(tokens[0].killed).toBe(true)
    expect(mac.prompts).toHaveLength(1)
  })

  it('stays off when the person cancels the prompt, or turns it off while it shows', async () => {
    const { mac, tokens, create } = fakeMac()
    const lid = create()
    await ready(lid, 'off')
    mac.answer = async () => { throw new Error('execution error: User canceled. (-128)') }
    expect(await lid.hold()).toBe(false)
    expect(lid.state()).toBe('off')
    mac.answer = () => new Promise(() => {})
    const held = lid.hold()
    await vi.waitFor(() => expect(mac.prompts).toHaveLength(2))
    lid.release()
    expect(lid.state()).toBe('off')
    expect(await held).toBe(false)
    expect(tokens.every((token) => token.killed)).toBe(true)
  })

  it('says why it cannot, without asking: a low battery, or sleep somebody turned off by hand', async () => {
    const empty = fakeMac({ battery: "Now drawing from 'Battery Power'\n 12%; discharging" })
    const lid = empty.create()
    await ready(lid, 'off')
    await expect(lid.hold()).rejects.toThrow('below 20%')
    expect(lid.state()).toBe('off')
    const byHand = fakeMac({ disabled: true })
    const other = byHand.create()
    await ready(other, 'off')
    await expect(other.hold()).rejects.toThrow('pmset')
    expect([...empty.mac.prompts, ...byHand.mac.prompts]).toEqual([])
  })

  it('goes off when its keeper ends it', async () => {
    const { tokens, create } = fakeMac()
    const lid = create()
    await ready(lid, 'off')
    await lid.hold()
    tokens[0].emit('exit', null, 'SIGTERM')
    await ready(lid, 'off')
  })

  it('notices sleep that a power cut left off, and turns it on again', async () => {
    const { mac, create } = fakeMac({ disabled: true, markers: ['cate-lid.5'] })
    const lid = create()
    await ready(lid, 'left')
    mac.answer = async () => {}
    await lid.restore()
    expect(mac.prompts[0]).toContain('disablesleep 0')
    expect(lid.state()).toBe('off')
    // Another workspace holding it is no leftover.
    await ready(fakeMac({ disabled: true, markers: ['cate-lid.5'], keeperAlive: true }).create(), 'off')
  })

  it('goes with the keep-awake request: starts one, and ends with it', async () => {
    const { mac, create } = fakeMac()
    const token = () => Object.assign(new EventEmitter(), { kill: () => true }) as unknown as ChildProcess
    const lid = create()
    const power = createPowerService({ busy: () => false, platform: 'darwin', spawn: token, lid: () => lid })
    await ready(lid, 'off')
    mac.answer = async () => { throw new Error('(-128)') }
    expect(await power.setLid(true)).toMatchObject({ requested: false, lid: 'off' })
    mac.answer = async () => { mac.disabled = true }
    mac.disabled = false
    expect(await power.setLid(true)).toMatchObject({ requested: true, endsAt: null, lid: 'on' })
    expect(power.set(30)).toMatchObject({ requested: true, lid: 'on' })
    expect(power.set(false)).toMatchObject({ requested: false, lid: 'off' })
    power.dispose()
  })
})

// The real keeper, over a `pmset` that writes to a file.
describe.skipIf(process.platform === 'win32')('the lid keeper of macOS', () => {
  const children: ChildProcess[] = []
  const dirs: string[] = []
  afterEach(() => {
    for (const child of children.splice(0)) child.kill('SIGKILL')
    for (const dir of dirs.splice(0)) fs.rmSync(dir, { recursive: true, force: true })
  })
  const start = (command: string, args: string[], env = process.env) => {
    const child = spawn(command, args, { stdio: 'ignore', env })
    children.push(child)
    return child
  }
  function machine() {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'cate-lid-'))
    dirs.push(dir)
    fs.writeFileSync(path.join(dir, 'battery'), "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t9%; charging")
    fs.writeFileSync(path.join(dir, 'pmset'), `#!/bin/sh\nif [ "$1" = -g ]; then cat '${dir}/battery'; else echo "$3" > '${dir}/disabled'; fi\n`, { mode: 0o755 })
    const keep = () => {
      const token = start('sleep', ['60'])
      const keeper = start('/bin/sh', ['-c', MAC_KEEPER, 'cate-lid', String(token.pid), dir, '0.1'], { ...process.env, PATH: `${dir}:${process.env.PATH}` })
      return { token, keeper, marked: () => vi.waitFor(() => expect(fs.existsSync(path.join(dir, `cate-lid.${keeper.pid}`))).toBe(true), 5000) }
    }
    const disabled = (value: string) => vi.waitFor(() => expect(fs.readFileSync(path.join(dir, 'disabled'), 'utf8').trim()).toBe(value), 5000)
    const markers = () => fs.readdirSync(dir).filter((name) => name.startsWith('cate-lid.'))
    return { dir, keep, disabled, markers }
  }
  const ended = (child: ChildProcess) => vi.waitFor(() => expect(child.exitCode ?? child.signalCode).not.toBeNull(), 5000)

  it('turns sleep on again when its token goes, even past a stale marker', async () => {
    const mac = machine()
    fs.writeFileSync(path.join(mac.dir, 'cate-lid.999999'), '')
    const { token, keeper } = mac.keep()
    await mac.disabled('1')
    token.kill('SIGKILL')
    await ended(keeper)
    await mac.disabled('0')
    expect(mac.markers()).toEqual([])
  })

  it('leaves sleep off while another workspace holds it', async () => {
    const mac = machine()
    const a = mac.keep()
    const b = mac.keep()
    await a.marked()
    await b.marked()
    await mac.disabled('1')
    a.token.kill()
    await ended(a.keeper)
    await mac.disabled('1')
    b.token.kill()
    await ended(b.keeper)
    await mac.disabled('0')
  })

  it('ends on a low battery, not while charging', async () => {
    const mac = machine()
    const { token, keeper } = mac.keep()
    await mac.disabled('1')
    expect(token.exitCode ?? token.signalCode).toBeNull()
    fs.writeFileSync(path.join(mac.dir, 'battery'), "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t19%; discharging; 1:02 remaining")
    await ended(keeper)
    await ended(token)
    await mac.disabled('0')
  })
})

describe.skipIf(process.platform === 'win32')('the lid keeper of Linux', () => {
  const dirs: string[] = []
  afterEach(() => { for (const dir of dirs.splice(0)) fs.rmSync(dir, { recursive: true, force: true }) })
  /** The real keeper, without the lock around it. */
  function machine(daemon = process.pid) {
    const supplies = fs.mkdtempSync(path.join(os.tmpdir(), 'cate-supplies-'))
    dirs.push(supplies)
    const battery = (name: string, values: Record<string, string>) => {
      fs.mkdirSync(path.join(supplies, name), { recursive: true })
      for (const [file, value] of Object.entries(values)) fs.writeFileSync(path.join(supplies, name, file), `${value}\n`)
    }
    const spawned = vi.fn((_command: string, _args: string[]) =>
      spawn('/bin/sh', ['-c', LINUX_KEEPER, 'cate-lid', String(daemon), supplies, '0.1'], { stdio: ['ignore', 'pipe', 'ignore'] }))
    const lid = createLid({ changed: vi.fn(), keeper: linuxKeeper({ spawn: spawned, inputDevices: () => 'Lid Switch' }) })
    return { lid, battery, spawned }
  }

  it('holds the lock until let go, asking nothing', async () => {
    const { lid, battery, spawned } = machine()
    battery('mouse', { type: 'Battery', scope: 'Device', status: 'Discharging', capacity: '3' })
    await ready(lid, 'off')
    expect(await lid.hold()).toBe(true)
    expect(spawned.mock.lastCall![0]).toBe('systemd-inhibit')
    expect(spawned.mock.lastCall![1]).toContain('--what=handle-lid-switch')
    const child = spawned.mock.results[0].value as ChildProcess
    lid.release()
    await vi.waitFor(() => expect(child.signalCode).toBe('SIGTERM'))
  })

  it('ends on a low battery and does not start on one', async () => {
    const { lid, battery } = machine()
    battery('BAT0', { type: 'Battery', status: 'Discharging', capacity: '50' })
    await ready(lid, 'off')
    expect(await lid.hold()).toBe(true)
    battery('BAT0', { capacity: '19' })
    await ready(lid, 'off')
    await expect(lid.hold()).rejects.toThrow('below 20%')
  })

  it('ends with the daemon, and says so when the lock is refused', async () => {
    const daemon = spawn('sleep', ['60'], { stdio: 'ignore' })
    const { lid } = machine(daemon.pid)
    await ready(lid, 'off')
    expect(await lid.hold()).toBe(true)
    daemon.kill('SIGKILL')
    await ready(lid, 'off')
    const refused = createLid({ changed: vi.fn(), keeper: linuxKeeper({ spawn: () => spawn('false', [], { stdio: ['ignore', 'pipe', 'ignore'] }), inputDevices: () => 'Lid Switch' }) })
    await ready(refused, 'off')
    await expect(refused.hold()).rejects.toThrow('did not allow')
  })
})

// The real keeper in the real PowerShell, over a `powercfg` that writes to a file.
describe.runIf(process.platform === 'win32')('the lid keeper of Windows', () => {
  it('changes the lid action while any workspace holds it, then puts the old one back', { timeout: 60_000 }, async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'cate-lid-'))
    const log = path.join(dir, 'log')
    const key = `HKCU:\\Software\\CateTest${process.pid}`
    const stub = `function powercfg {
      if ($args[0] -eq '/getactivescheme') { 'Power Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced)' }
      elseif ($args[0] -eq '/qh') { 'AC: 0x00000001'; 'DC: 0x00000002' }
      else { Add-Content -LiteralPath '${log}' ($args -join ' ') }
    }\n`
    const children: ChildProcess[] = []
    const keep = async (name: string) => {
      const flag = path.join(dir, name)
      fs.mkdirSync(flag)
      const child = spawn(...powershell(stub + windowsKeeperScript({ pid: process.pid, flag, key })), { stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true })
      children.push(child)
      let said = ''
      child.stdout!.on('data', (chunk: Buffer) => { said += chunk.toString() })
      await vi.waitFor(() => expect(said).toContain('on'), 20_000)
      return async () => {
        fs.rmSync(flag, { recursive: true })
        await vi.waitFor(() => expect(child.exitCode).toBe(0), 20_000)
      }
    }
    const last = () => fs.readFileSync(log, 'utf8').split(/\r?\n/).filter((line) => line.includes('valueindex')).slice(-2).map((line) => line.split(' ').at(-1))
    try {
      const endA = await keep('a')
      const endB = await keep('b')
      expect(last()).toEqual(['0', '0'])
      await endA()
      expect(last()).toEqual(['0', '0'])
      await endB()
      expect(last()).toEqual(['1', '2'])
    } finally {
      for (const child of children) child.kill()
      fs.rmSync(dir, { recursive: true, force: true })
    }
  })
})
