import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { EventEmitter } from 'node:events'
import type { ChildProcess } from 'node:child_process'
import { isRpcError } from '@kernel/rpc/contract'
import { createPowerService, linuxScreenCommand, powerHelperCommand } from './runtime'

beforeEach(() => { vi.useFakeTimers() })
afterEach(() => { vi.useRealTimers() })

it('builds the helper that waits on the daemon pid per platform', () => {
  expect(powerHelperCommand('darwin', 42)).toEqual({ command: 'caffeinate', args: ['-i', '-w', '42'] })
  expect(powerHelperCommand('linux', 42)).toEqual({
    command: 'systemd-inhibit',
    args: ['--what=idle:sleep', '--who=Cate', '--why=Workspace work is running', '--mode=block', 'tail', '--pid=42', '-f', '/dev/null'],
  })
  const win = powerHelperCommand('win32', 42)!
  expect(win.command).toBe('powershell.exe')
  expect(win.args.slice(0, 3)).toEqual(['-NoProfile', '-NonInteractive', '-Command'])
  expect(win.args[3]).toContain('SetThreadExecutionState([uint32]2147483649)')
  expect(win.args[3]).toContain('Wait-Process -Id 42')
  expect(powerHelperCommand('freebsd', 42)).toBeNull()
})

function fakeSpawn() {
  const children: Array<ChildProcess & { killed: boolean }> = []
  const spawn = vi.fn((_command: string, _args: string[]) => {
    const emitter = new EventEmitter()
    const child = Object.assign(emitter, {
      killed: false,
      kill() {
        child.killed = true
        queueMicrotask(() => emitter.emit('exit', null, 'SIGTERM'))
        return true
      },
    }) as unknown as ChildProcess & { killed: boolean }
    children.push(child)
    return child
  })
  return { spawn, children }
}

it('holds the machine awake while work runs', () => {
  const { spawn, children } = fakeSpawn()
  let busy = false
  const power = createPowerService({ busy: () => busy, platform: 'darwin', pid: 7, spawn, pollMs: 1000 })
  expect(power.state()).toEqual({ requested: false, endsAt: null, busy: false, holding: false, canKeepScreenOn: true, lid: null })

  busy = true
  vi.advanceTimersByTime(1000)
  expect(spawn).toHaveBeenCalledWith('caffeinate', ['-i', '-w', '7'])
  expect(power.state()).toMatchObject({ busy: true, holding: true })

  busy = false
  power.refresh()
  expect(children[0].killed).toBe(true)
  expect(power.state().holding).toBe(false)
  power.dispose()
})

it('keeps a timed request until it lapses', () => {
  const { spawn, children } = fakeSpawn()
  const power = createPowerService({ busy: () => false, platform: 'darwin', pid: 7, spawn, now: () => Date.now() })
  const states: boolean[] = []
  power.subscribe((s) => states.push(s.holding))

  const state = power.set(30)
  expect(state).toMatchObject({ requested: true, holding: true })
  expect(state.endsAt).toBe(Date.now() + 30 * 60_000)
  vi.advanceTimersByTime(30 * 60_000)
  expect(children[0].killed).toBe(true)
  expect(power.state()).toEqual({ requested: false, endsAt: null, busy: false, holding: false, canKeepScreenOn: true, lid: null })
  expect(states).toEqual([true, false])

  power.set(null)
  expect(power.state()).toMatchObject({ requested: true, endsAt: null, holding: true })
  power.set(false)
  expect(power.state().holding).toBe(false)
  expect(() => power.set(7 as never)).toThrow()
  try { power.set(7 as never) } catch (err) { expect(isRpcError(err, 'rejected')).toBe(true) }
  power.dispose()
})

it('does not respawn a helper that failed until the request changes', () => {
  const { spawn, children } = fakeSpawn()
  const power = createPowerService({ busy: () => true, platform: 'darwin', pid: 7, spawn, pollMs: 1000 })
  expect(spawn).toHaveBeenCalledTimes(1)
  children[0].emit('error', new Error('ENOENT'))
  vi.advanceTimersByTime(5000)
  expect(spawn).toHaveBeenCalledTimes(1)
  expect(power.state().holding).toBe(false)
  power.set(60)
  expect(spawn).toHaveBeenCalledTimes(2)
  power.dispose()
})

it('keeps the screen on with a request while it is set to, never for work alone', () => {
  const { spawn, children } = fakeSpawn()
  let screen = true
  const power = createPowerService({ busy: () => true, screen: () => screen, platform: 'darwin', pid: 7, spawn })
  expect(spawn.mock.lastCall).toEqual(['caffeinate', ['-i', '-w', '7']])

  power.set(null)
  expect(children[0].killed).toBe(true)
  expect(spawn.mock.lastCall).toEqual(['caffeinate', ['-d', '-i', '-w', '7']])
  power.refresh()
  expect(spawn).toHaveBeenCalledTimes(2)

  screen = false
  power.refresh()
  expect(children[1].killed).toBe(true)
  expect(spawn.mock.lastCall).toEqual(['caffeinate', ['-i', '-w', '7']])

  screen = true
  power.refresh()
  power.set(false)
  expect(spawn.mock.lastCall).toEqual(['caffeinate', ['-i', '-w', '7']])
  expect(power.state()).toMatchObject({ requested: false, busy: true, holding: true })
  power.dispose()
})

it('says whether the machine can keep its screen on', () => {
  const can = (platform: NodeJS.Platform, linuxScreen: string[] | null = null) => {
    const power = createPowerService({ busy: () => false, platform, linuxScreen, spawn: fakeSpawn().spawn })
    power.dispose()
    return power.state().canKeepScreenOn
  }
  expect([can('darwin'), can('win32'), can('linux'), can('linux', ['kde-inhibit'])]).toEqual([true, true, false, true])
  expect(powerHelperCommand('win32', 42, true)!.args[3]).toContain('SetThreadExecutionState([uint32]2147483651)')
})

it('keeps the screen of a Linux desktop on through the command of that desktop', () => {
  const on = (desktop: string, installed: string) => linuxScreenCommand({ XDG_CURRENT_DESKTOP: desktop, PATH: '/bin:/usr/bin' }, (file) => file === `/usr/bin/${installed}`)?.[0] ?? null
  expect(on('ubuntu:GNOME', 'gnome-session-inhibit')).toBe('gnome-session-inhibit')
  expect(on('X-Cinnamon', 'cinnamon-session-inhibit')).toBe('cinnamon-session-inhibit')
  expect(on('KDE', 'kde-inhibit')).toBe('kde-inhibit')
  expect(on('KDE', 'gnome-session-inhibit')).toBeNull()
  expect(on('sway', 'gnome-session-inhibit')).toBeNull()
  const args = powerHelperCommand('linux', 42, true, ['kde-inhibit', '--power'])!.args
  expect(args.slice(-6)).toEqual(['--mode=block', 'kde-inhibit', '--power', 'tail', '--pid=42', '-f', '/dev/null'].slice(-6))
})
