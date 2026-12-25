import { beforeEach, describe, expect, it, vi } from 'vitest'
import { EventEmitter } from 'node:events'

const app = vi.hoisted(() => {
  const { EventEmitter: Emitter } = require('node:events') as typeof import('node:events')
  return Object.assign(new Emitter(), { quit: vi.fn() })
})
vi.mock('electron', () => ({ app }))

import { Connections, createClientIdentity } from '@client/connections'
import { stoppingWorkspaces } from '@client/machines'
import { MACHINE_CAPABILITIES, WORKSPACE_CAPABILITIES } from '@panels/capabilities'
import { FakeMachine, fakeEntry, fakeWorkspace } from '../../../test/fakeMachine'
import { createQuitController, decideQuitPrompt } from './lifecycle'
import { createAutoUpdater } from './updater/autoUpdater'
import type { MessageBoxRequest } from '../contract'

const quitAttempt = () => {
  const event = { preventDefault: vi.fn() }
  app.emit('before-quit', event)
  return event
}
const flush = () => new Promise((resolve) => setImmediate(resolve))

describe('decideQuitPrompt', () => {
  it('quits right away without blockers or the warn setting', () => {
    expect(decideQuitPrompt({ warnBeforeQuit: false, blockers: [] })).toBeNull()
    expect(decideQuitPrompt({ warnBeforeQuit: true, blockers: [] })).toEqual({ message: 'Quit Cate?' })
  })

  it('names client-local work in progress', () => {
    expect(decideQuitPrompt({ warnBeforeQuit: false, blockers: ['Importing 3 files'] })?.message).toBe('Importing 3 files is still in progress. Quit anyway?')
    expect(decideQuitPrompt({ warnBeforeQuit: false, blockers: ['a', 'b'] })?.message).toBe('2 tasks are still in progress. Quit anyway?')
  })
})

describe('quit controller', () => {
  beforeEach(() => {
    app.removeAllListeners()
    app.quit.mockClear()
  })

  it('cleans up, then commits the quit', async () => {
    const beforeExit = vi.fn(async () => {})
    const quit = createQuitController({ warnBeforeQuit: () => false, blockers: () => [], stopping: async () => [], leave: async () => {}, beforeExit, showMessage: async () => null })
    quit.install()
    expect(quitAttempt().preventDefault).toHaveBeenCalled()
    await flush()
    expect(beforeExit).toHaveBeenCalledOnce()
    expect(quit.committed()).toBe(true)
    expect(app.quit).toHaveBeenCalledOnce()
    expect(quitAttempt().preventDefault).not.toHaveBeenCalled()
  })

  it('asks before stopping workspaces with running work, then leaves them', async () => {
    const showMessage = vi.fn(async () => 0)
    const leave = vi.fn(async () => {})
    const stopping = async () => [{ workspaceId: 'this/a', name: 'cate', work: [{ kind: 'agents' as const, label: 'Claude' }] }]
    const quit = createQuitController({ warnBeforeQuit: () => false, blockers: () => [], stopping, leave, beforeExit: async () => {}, showMessage })
    quit.install()
    quitAttempt()
    await flush()
    expect(showMessage).toHaveBeenCalledWith(expect.objectContaining({ message: 'Quitting stops cate', buttons: ['Stop and Quit', 'Cancel'] }))
    expect(leave).toHaveBeenCalledOnce()
    expect(app.quit).toHaveBeenCalledOnce()
  })

  it('asks once for the work on two machines, then leaves both', async () => {
    const machine = (name: string) => {
      const fake = new FakeMachine()
      fake.list = [fakeEntry(name, `/${name}`, { open: true, work: [{ kind: 'agents', label: `Claude on ${name}` }] })]
      fake.workspaces.set(name, fakeWorkspace())
      return fake
    }
    const [here, box] = [machine('here'), machine('box')]
    const connections = new Connections({
      identity: createClientIdentity({ device: { name: 'd', publicKey: 'FP' }, features: [] }),
      capabilities: { machine: MACHINE_CAPABILITIES, workspace: WORKSPACE_CAPABILITIES },
      version: '9.0.0',
      transports: { dialLocal: here.dial, dialCommand: () => box.dial() },
    })
    const opened = [
      connections.open('this/here', connections.connect('this', { kind: 'this' }), 'here'),
      connections.open('box/box', connections.connect('box', { kind: 'ssh', target: { destination: 'box' } }), 'box'),
    ]
    await vi.waitFor(() => expect(opened.map((c) => c.state.kind)).toEqual(['connected', 'connected']))
    const showMessage = vi.fn(async (_request: MessageBoxRequest) => 0)
    createQuitController({
      warnBeforeQuit: () => true, blockers: () => [], beforeExit: async () => {}, showMessage,
      stopping: () => stoppingWorkspaces({ get: () => undefined }, connections),
      leave: () => connections.leaveAll(),
    }).install()
    quitAttempt()
    await vi.waitFor(() => expect(app.quit).toHaveBeenCalledOnce())
    expect(showMessage).toHaveBeenCalledOnce()
    const request = showMessage.mock.calls[0]![0]
    expect(request.message).toBe('Quitting stops 2 workspaces')
    expect(request.detail).toContain('Claude on here')
    expect(request.detail).toContain('Claude on box')
    expect([here.left, box.left]).toEqual([['here'], ['box']])
  })

  it('a cancelled confirmation leaves the app running; a confirmed one quits', async () => {
    let answer = 1
    const showMessage = vi.fn(async () => answer)
    const beforeExit = vi.fn(async () => {})
    const quit = createQuitController({ warnBeforeQuit: () => false, blockers: () => ['Importing files'], stopping: async () => [], leave: async () => {}, beforeExit, showMessage })
    quit.install()
    quitAttempt()
    await flush()
    expect(app.quit).not.toHaveBeenCalled()
    expect(beforeExit).not.toHaveBeenCalled()
    answer = 0
    quitAttempt()
    await flush()
    expect(app.quit).toHaveBeenCalledOnce()
    quitAttempt()
    await flush()
    expect(showMessage).toHaveBeenCalledTimes(2)
    expect(beforeExit).toHaveBeenCalledOnce()
    expect(quit.committed()).toBe(true)
  })

  it('flushes before an update installer can close windows, without another generic quit warning', async () => {
    let finishCleanup!: () => void
    const beforeExit = vi.fn(() => new Promise<void>((resolve) => { finishCleanup = resolve }))
    const showMessage = vi.fn()
    const quit = createQuitController({ warnBeforeQuit: () => true, blockers: () => [], stopping: async () => [], leave: async () => {}, beforeExit, showMessage })
    quit.install()
    const install = vi.fn(() => {
      expect(quit.committed()).toBe(true)
      expect(quitAttempt().preventDefault).not.toHaveBeenCalled()
    })
    const engine = Object.assign(new EventEmitter(), {
      autoDownload: false, autoInstallOnAppQuit: false, allowPrerelease: false,
      forceDevUpdateConfig: false, disableDifferentialDownload: false,
      checkForUpdatesAndNotify: async () => ({}), checkForUpdates: async () => ({}),
      quitAndInstall: install,
    })
    const updater = createAutoUpdater({
      updater: engine,
      app: { isPackaged: true, getVersion: () => '2.0.3', moveToApplicationsFolder: () => true },
      state: { get: () => ({ pendingVersion: null, attempts: 0 }), set: () => {} },
      track: () => {}, broadcast: () => {}, showMessage: async () => 1, openExternal: () => {},
      canSelfUpdate: () => true, betaUpdatesEnabled: () => false,
      restartForUpdate: quit.restartForUpdate, cancelUpdateRestart: quit.cancelUpdateRestart,
      setTimeout: () => {}, setInterval: () => {},
    })
    updater.start()
    engine.emit('update-downloaded', { version: '2.0.4' })
    const requested = updater.installNow()
    expect(beforeExit).toHaveBeenCalledOnce()
    expect(showMessage).not.toHaveBeenCalled()
    expect(install).not.toHaveBeenCalled()
    // Another window or a normal quit cannot race the pending cleanup.
    await expect(updater.installNow()).resolves.toBe(false)
    quitAttempt()
    expect(beforeExit).toHaveBeenCalledOnce()
    finishCleanup()
    await expect(requested).resolves.toBe(true)
    expect(install).not.toHaveBeenCalled()
    await flush()
    expect(install).toHaveBeenCalledOnce()
    expect(install).toHaveBeenCalledWith(false, true)
  })

  it('can cancel an update restart for client-local work, then retry', async () => {
    let answer = 1
    const beforeExit = vi.fn(async () => {})
    const showMessage = vi.fn(async () => answer)
    const quit = createQuitController({ warnBeforeQuit: () => true, blockers: () => ['Importing files'], stopping: async () => [], leave: async () => {}, beforeExit, showMessage })
    const install = vi.fn()
    await expect(quit.restartForUpdate(install)).resolves.toBe(false)
    expect(quit.committed()).toBe(false)
    expect(beforeExit).not.toHaveBeenCalled()
    expect(install).not.toHaveBeenCalled()
    answer = 0
    await expect(quit.restartForUpdate(install)).resolves.toBe(true)
    await flush()
    expect(beforeExit).toHaveBeenCalledOnce()
    expect(install).toHaveBeenCalledOnce()
  })

  it('asks once for everything quitting would end', async () => {
    const showMessage = vi.fn(async () => 0)
    const stopping = async () => [{ workspaceId: 'a', name: 'cate', work: [{ kind: 'agents' as const, label: 'Claude' }] }]
    const quit = createQuitController({ warnBeforeQuit: () => true, blockers: () => ['Importing files'], stopping, leave: async () => {}, beforeExit: async () => {}, showMessage })
    quit.install()
    quitAttempt()
    await flush()
    expect(app.quit).toHaveBeenCalledOnce()
    expect(showMessage).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ message: 'Quitting stops cate', detail: expect.stringContaining('Importing files') }))
  })

  it('a restart for an update leaves no workspace and does not ask about their work', async () => {
    const leave = vi.fn(async () => {})
    const showMessage = vi.fn(async () => 1)
    const stopping = vi.fn(async () => [{ workspaceId: 'a', name: 'cate', work: [{ kind: 'agents' as const, label: 'Claude' }] }])
    const quit = createQuitController({ warnBeforeQuit: () => true, blockers: () => [], stopping, leave, beforeExit: async () => {}, showMessage })
    const install = vi.fn()
    await expect(quit.restartForUpdate(install)).resolves.toBe(true)
    await flush()
    expect(install).toHaveBeenCalledOnce()
    expect(showMessage).not.toHaveBeenCalled()
    expect(leave).not.toHaveBeenCalled()
  })

  it('restores normal quit checks if the installer fails', async () => {
    const showMessage = vi.fn(async () => 1)
    const quit = createQuitController({ warnBeforeQuit: () => true, blockers: () => [], stopping: async () => [], leave: async () => {}, beforeExit: async () => {}, showMessage })
    quit.install()
    await expect(quit.restartForUpdate(() => quit.cancelUpdateRestart())).resolves.toBe(true)
    await flush()
    expect(quit.committed()).toBe(false)
    expect(quitAttempt().preventDefault).toHaveBeenCalled()
    await flush()
    expect(showMessage).toHaveBeenCalledOnce()
    expect(app.quit).not.toHaveBeenCalled()
  })
})

