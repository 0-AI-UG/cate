// Who a terminal is in use by while a phone is connected: the phone's core and
// a desktop on their own connections to the real terminal service. The app
// tells the core what is in view (ios/Tests/TerminalUITests.swift).

import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { attachSessions, type ConnectionLookup } from '@client/host'
import { createLifecycleBus } from '@kernel/lifecycle/contract'
import { createLogger } from '@kernel/log/contract'
import { createCapabilityProxy, RpcClient, setWorkspaceResolver } from '@kernel/rpc/client'
import { createMemoryPortPair, type DeviceInfo } from '@kernel/rpc/contract'
import { RpcServer } from '@kernel/rpc/runtime'
import { fakeStream } from '@services/agents/client/testing'
import { bindTerminal } from '@services/terminal/client'
import { processCapability, type TerminalHolder } from '@services/terminal/contract'
import { createTerminalService, processCapabilityImpl, type PtyProcess } from '@services/terminal/runtime'
import type { MobileBridge, MobileTerminalEvent } from '../contract'
import { createMobileConversations } from './conversations'
import { createMobileTerminals } from './terminals'

const cleanups: Array<() => unknown> = []
// The terminals are pretend: nothing here may signal a real process.
beforeEach(() => { vi.spyOn(process, 'kill').mockReturnValue(true) })
afterEach(async () => {
  for (const stop of cleanups.splice(0).reverse()) await stop()
  expect(process.kill).not.toHaveBeenCalled()
  vi.restoreAllMocks()
})

const PHONE = '45x70', DESKTOP = '120x40'

async function setup() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'cate-in-use-'))
  let size = ''
  const exits: Array<(exit: { exitCode: number }) => void> = []
  // No process of this computer has this id.
  const pty: PtyProcess = {
    pid: 2 ** 30, process: 'zsh', onData() {}, onExit(listener) { exits.push(listener) }, write() {}, pause() {}, resume() {},
    kill() { for (const exit of exits) exit({ exitCode: 0 }) },
    resize(cols: number, rows: number) { size = `${cols}x${rows}` },
  }
  const service = createTerminalService({
    root: dir, logDir: path.join(dir, 'logs'),
    trust: { isTrusted: () => true, requireTrusted() {} },
    settings: { getAll: () => ({ defaultShellPath: '' }), subscribe: () => () => {} },
    log: createLogger('test'), env: () => ({}), spawnPty: () => pty, signalGroup: () => {}, resolveShell: () => ({ path: '/bin/zsh', args: [] }),
  })
  cleanups.push(() => fs.rmSync(dir, { recursive: true, force: true }), () => service.shutdown())
  const server = new RpcServer({ version: '1.0.0', lifecycle: createLifecycleBus() })
  server.register(processCapability, processCapabilityImpl(service))

  const connect = async (clientId: string, device: DeviceInfo) => {
    const client = new RpcClient({ version: '1.0.0', identity: { client: { clientId, device, features: [] } } })
    const join = async () => {
      const [serverPort, clientPort] = createMemoryPortPair()
      server.serve(serverPort)
      await client.attach(clientPort)
    }
    await join()
    return { process: createCapabilityProxy(client, processCapability), join, lose: () => client.detach('lost'), close: () => client.close() }
  }

  const phone = await connect('phone', { name: 'Pocket', publicKey: 'p', kind: 'phone' })
  const desktop = await connect('desktop', { name: 'Studio', publicKey: 'd' })
  const { id } = await desktop.process.spawn({ cols: 80, rows: 24 })

  const session = {
    getSnapshot: () => ({ rev: 1, snapshot: { ptyId: id, status: 'running', title: 'zsh', cwd: null, activity: { type: 'idle' }, exitCode: null, error: null } }),
    subscribe: () => () => {}, release() {},
  }
  const runtime = { process: phone.process, agents: { panels: () => fakeStream().sub, conversation: () => fakeStream().sub } }
  const connection = { runtime, subscribeSession: () => session }
  cleanups.push(
    attachSessions({ get: () => connection, subscribe: () => () => {} } as unknown as ConnectionLookup),
    setWorkspaceResolver(() => runtime as never),
  )
  let onPhone: TerminalHolder | null = null
  const bridge = (async (_method: string, event: MobileTerminalEvent) => {
    if (event.kind === 'held') onPhone = event.by
    return null
  }) as MobileBridge
  const terminals = createMobileTerminals(bridge)
  const conversations = createMobileConversations(bridge)
  const viewers = () => service.statuses()[id].viewers

  let onDesktop: TerminalHolder | null = null
  return {
    phone,
    viewers,
    /** The phone opens the terminal's panel, in view. */
    async openOnPhone() {
      const before = viewers()
      terminals.open({ terminalId: 'v', workspaceId: 'ws', panelId: 'p1' })
      cleanups.push(() => terminals.get('v')?.close())
      await vi.waitFor(() => expect(viewers()).toBe(before + 1))
      terminals.get('v')!.fit(45, 70)
      return terminals.get('v')!
    },
    openChat: () => {
      conversations.watch({ viewId: 'chat', workspaceId: 'ws', panelId: 'p1' })
      cleanups.push(() => conversations.unwatch('chat'))
    },
    async openOnDesktop() {
      const binding = bindTerminal({
        terminal: { write: (_data, done) => done?.(), reset() {}, onData: () => ({ dispose() {} }) },
        process: desktop.process, id, onHeld: (by) => { onDesktop = by },
      })
      cleanups.push(() => binding.dispose())
      await vi.waitFor(() => expect(binding.viewer).not.toBeNull())
      binding.want({ cols: 120, rows: 40 })
      return binding
    },
    /** The terminal has `grid`, and says so where it is in use elsewhere. */
    async inUse(grid: string, by: { phone?: string; desktop?: string }) {
      await vi.waitFor(() => {
        expect({ size, phone: onPhone?.name, desktop: onDesktop?.name }).toEqual({ size: grid, phone: by.phone, desktop: by.desktop })
      })
      // Nothing under way changes it.
      await desktop.process.read({ id })
      expect({ size, phone: onPhone?.name, desktop: onDesktop?.name }).toEqual({ size: grid, phone: by.phone, desktop: by.desktop })
    },
  }
}

describe('who a terminal is in use by', () => {
  it('is never the phone for watching the agent\'s chat', async () => {
    const t = await setup()
    t.openChat()
    await t.openOnDesktop()
    await t.inUse(DESKTOP, {})
    expect(t.viewers()).toBe(1)
  })

  it('is the phone while its terminal is in view, and no longer once a chat covers it', async () => {
    const t = await setup()
    const view = await t.openOnPhone()
    await t.inUse(PHONE, {})
    await t.openOnDesktop()
    await t.inUse(PHONE, { desktop: 'Pocket' })
    view.show(false)
    t.openChat()
    // The desktop has it, also once the person is back from the chat.
    await t.inUse(DESKTOP, { phone: 'Studio' })
    view.show(true)
    await t.inUse(DESKTOP, { phone: 'Studio' })
  })

  it('is nobody but the desktop after the phone closes its terminal', async () => {
    const t = await setup()
    const view = await t.openOnPhone()
    await t.openOnDesktop()
    await t.inUse(PHONE, { desktop: 'Pocket' })
    view.close()
    await t.inUse(DESKTOP, {})
    expect(t.viewers()).toBe(1)
  })

  it('stays the desktop when the phone opens the terminal, until the person takes it there', async () => {
    const t = await setup()
    await t.openOnDesktop()
    await t.inUse(DESKTOP, {})
    const view = await t.openOnPhone()
    await t.inUse(DESKTOP, { phone: 'Studio' })
    view.take()
    await t.inUse(PHONE, { desktop: 'Pocket' })
  })

  it('is the phone once the desktop no longer shows the terminal', async () => {
    const t = await setup()
    const desktop = await t.openOnDesktop()
    await t.openOnPhone()
    await t.inUse(DESKTOP, { phone: 'Studio' })
    desktop.show(false)
    await t.inUse(PHONE, { desktop: 'Pocket' })
  })

  it('is the desktop when the phone\'s connection is gone, and a covered terminal does not take it on coming back', async () => {
    const t = await setup()
    const view = await t.openOnPhone()
    await t.openOnDesktop()
    await t.inUse(PHONE, { desktop: 'Pocket' })
    t.phone.lose()
    await t.inUse(DESKTOP, {})
    view.show(false)
    await t.phone.join()
    await vi.waitFor(() => expect(t.viewers()).toBe(2))
    await t.inUse(DESKTOP, { phone: 'Studio' })
  })

  it('does not go to a phone that comes back with its terminal covered, also with no desktop on it', async () => {
    const t = await setup()
    const view = await t.openOnPhone()
    await t.inUse(PHONE, {})
    t.phone.lose()
    view.show(false)
    await t.phone.join()
    await vi.waitFor(() => expect(t.viewers()).toBe(1))
    await t.openOnDesktop()
    await t.inUse(DESKTOP, { phone: 'Studio' })
  })
})
