// The phone's core over computers in memory, as the app uses it: its state
// and its core API.

import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { startClientCore, type ClientCore } from '@client/core'
import { MACHINES_DOCUMENT } from '@client/machines'
import { BUILT_IN_BY_ID, DEFAULT_DARK_THEME_ID } from '@kernel/interaction/contract'
import { createMachineSettingsMirrors } from '@kernel/settings/client'
import { RpcError } from '@kernel/rpc/contract'
import { settingsCapability } from '@kernel/settings/contract/capability'
import { createMemoryDeviceStore } from '@kernel/state/contract'
import { MACHINE_CAPABILITIES, WORKSPACE_CAPABILITIES } from '@panels/capabilities'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { machineSettingsTable } from '@panels/settings'
import { formatPairingCode, parsePairingCode } from '@runtime/pairing/contract'
import { powerCapability, type KeepAwakeDuration, type PowerState } from '@runtime/power/contract'
import { pushCapability } from '@runtime/push/contract'
import { FakeMachine, fakeEntry, fakeWorkspace } from '../../../test/fakeMachine'
import { createCoreApi, type CoreParts } from './api'
import type { MobileClient } from './boot'
import { createMobileComputers } from './computers'
import { createMobileOpening } from './opening'
import { snapshotOf, type StateParts } from './state'

const STUDIO = 'aaaaaaaaaaaaaaaa'
const LAPTOP = 'bbbbbbbbbbbbbbbb'
const codeOf = (machineId: string) => formatPairingCode({ machineId, secretId: 'cccc', secret: new Uint8Array(10) })

/** A computer with the workspaces `a` and `b`, neither of them open. */
class Computer extends FakeMachine {
  readonly pushes: string[] = []
  readonly set: Record<string, unknown> = {}
  readonly awake: KeepAwakeDuration[] = []

  constructor(machineId: string, name: string, refuse?: () => RpcError | null) {
    super({ refuse, info: { machineId, machineName: name, machineSleeps: false } })
    this.list = [fakeEntry('a', '/srv/app'), fakeEntry('b', '/srv/site')]
    this.workspaces.set('a', fakeWorkspace('/srv/app'))
    this.workspaces.set('b', fakeWorkspace('/srv/site'))
    const registered = { registered: true, blocked: null }
    this.server.register(pushCapability, {
      register: ({ target }) => { this.pushes.push(target); return registered },
      unregister: () => { this.pushes.push('unregistered'); return { registered: false, blocked: null } },
      status: () => registered,
    })
    this.server.register(settingsCapability, {
      getAll: () => machineSettingsTable.defaults as never,
      set: ({ key, value }) => { this.set[key] = value },
      subscribe: (_params, sink, _ctx) => { sink.emit({ kind: 'snapshot', rev: 0, snapshot: { ...machineSettingsTable.defaults } }) },
    })
    const power: PowerState = { requested: false, endsAt: null, busy: false, holding: false, canKeepScreenOn: false, lid: null }
    this.server.register(powerCapability, {
      get: () => power,
      set: ({ duration }) => { this.awake.push(duration); return power },
      setLid: () => power,
      subscribe: (_params, sink, _ctx) => { sink.emit({ kind: 'snapshot', rev: 0, snapshot: power }) },
    })
  }

  open(id: string, open = true): void {
    this.setList(this.list.map((w) => (w.id === id ? { ...w, open } : w)))
  }

  goAway(): void {
    this.down = true
    this.dropAll()
  }
}

let studio: Computer
let laptop: Computer
let store: ReturnType<typeof createMemoryDeviceStore>
let core: ClientCore

async function start() {
  const computers: Record<string, Computer> = { [STUDIO]: studio, [LAPTOP]: laptop }
  const pair = async (input: string) => ({ machineId: parsePairingCode(input).machineId, endpoints: [], publicKey: 'KEY' })
  core = await startClientCore({
    device: { name: 'phone', publicKey: 'K' },
    features: [],
    deviceStore: store,
    transports: { dialNetwork: ({ machineId }) => computers[machineId].dial('message'), pair },
    version: '9.0.0',
    panels: PANEL_DEFINITIONS,
    capabilities: { machine: MACHINE_CAPABILITIES, workspace: WORKSPACE_CAPABILITIES },
  })
  const client = { ...core, version: '9.0.0', pair, settings: { get: () => null } } as unknown as MobileClient
  const machineSettings = createMachineSettingsMirrors(machineSettingsTable)
  const facts = createMobileComputers(client, machineSettings)
  const api = createCoreApi(client, { opening: createMobileOpening(client), computers: facts, machineSettings } as unknown as CoreParts)
  const parts = {
    agents: { agents: () => [] },
    relations: { enabled: () => false },
    computers: facts,
    links: { prompt: () => null },
    threads: { snapshot: () => ({ threads: [], unreportedAgents: null, search: { query: '', workspaceIds: [] } }) },
    appearance: { theme: () => BUILT_IN_BY_ID[DEFAULT_DARK_THEME_ID] },
  } as unknown as StateParts
  core.machines.start()
  const state = () => snapshotOf(client, parts)
  return {
    api,
    settings: machineSettings,
    state,
    computer: (name: string) => state().machines.find((machine) => machine.name === name)!,
    /** The workspaces as `computer name: kind`. */
    shown: () => state().workspaces.map((w) => `${state().machines.find((m) => m.id === w.machine)!.name} ${w.name}: ${w.connection.kind}`),
    idOf: (computer: string, name: string) => state().workspaces.find((w) => w.name === name && state().machines.find((m) => m.id === w.machine)!.name === computer)!.id,
  }
}

async function connected(...machineIds: string[]) {
  const phone = await start()
  for (const machineId of machineIds) {
    expect(await phone.api['machines.pair']({ input: codeOf(machineId) })).toEqual({ ok: true })
  }
  await vi.waitFor(() => expect(phone.state().workspaces).toHaveLength(machineIds.length * 2))
  return phone
}

beforeEach(() => {
  studio = new Computer(STUDIO, 'studio')
  laptop = new Computer(LAPTOP, 'laptop')
  store = createMemoryDeviceStore()
})
afterEach(() => core.dispose())

it('connects to a computer once with a code, and shows all its workspaces without opening any', async () => {
  const phone = await connected(STUDIO)
  expect(phone.shown()).toEqual(['studio app: closed', 'studio site: closed'])
  expect(phone.computer('studio').connection).toMatchObject({ kind: 'connected', usable: true, actions: [] })
  expect(studio.opened).toEqual([])
  expect(await phone.api['machines.pair']({ input: 'hello' })).toEqual({ ok: false, message: 'That is not a Cate pairing code.' })
})

it('opens workspaces that are closed, two of one computer over one connection', async () => {
  const phone = await connected(STUDIO)
  await phone.api['workspaces.open']({ workspaceId: phone.idOf('studio', 'app') })
  await phone.api['workspaces.open']({ workspaceId: phone.idOf('studio', 'site') })
  await vi.waitFor(() => expect(phone.shown()).toEqual(['studio app: connected', 'studio site: connected']))
  expect(studio.opened).toEqual(['a', 'b'])
  expect(studio.dials).toBe(1)
})

it('asks for trust before an untrusted workspace opens, and leaves it when the answer is no', async () => {
  studio.workspaces.set('a', fakeWorkspace('/srv/app', { trusted: false }))
  const phone = await connected(STUDIO)
  const workspaceId = phone.idOf('studio', 'app')
  await phone.api['workspaces.open']({ workspaceId })
  await vi.waitFor(() => expect(phone.state().trustPrompt).toMatchObject({ workspaceId, label: 'studio:/srv/app' }))
  await phone.api['workspaces.answerTrust']({ trusted: false })
  await vi.waitFor(() => expect(phone.shown()[0]).toBe('studio app: closed'))

  await phone.api['workspaces.open']({ workspaceId })
  await vi.waitFor(() => expect(phone.state().trustPrompt).not.toBeNull())
  expect(await phone.api['workspaces.answerTrust']({ trusted: true })).toEqual({ ok: true })
  await vi.waitFor(() => expect(phone.shown()[0]).toBe('studio app: connected'))
})

it('joins what is open on the computer, also later, but asks nothing', async () => {
  studio.open('a')
  studio.workspaces.set('b', fakeWorkspace('/srv/site', { trusted: false }))
  const phone = await connected(STUDIO)
  await vi.waitFor(() => expect(phone.shown()).toEqual(['studio app: connected', 'studio site: closed']))
  studio.open('b')
  await vi.waitFor(() => expect(studio.left).toEqual(['b']))
  expect(phone.state().trustPrompt).toBeNull()
  expect(phone.state().workspaces[1]).toMatchObject({ open: true, connection: { kind: 'closed' } })
})

it('shows the workspaces an offline computer had, also after the app starts again', async () => {
  let phone = await connected(STUDIO)
  studio.goAway()
  await vi.waitFor(() => expect(phone.computer('studio').connection).toMatchObject({ kind: 'offline', title: 'Offline', actions: ['retry'] }))
  expect(phone.shown()).toEqual(['studio app: closed', 'studio site: closed'])
  expect(phone.computer('studio')).toMatchObject({ power: null, push: null, whenClosed: null })

  core.dispose()
  phone = await start()
  await vi.waitFor(() => expect(phone.computer('studio').connection.kind).toBe('offline'))
  expect(phone.shown()).toEqual(['studio app: closed', 'studio site: closed'])
})

it('does not open a workspace again that closed on the computer while the phone was away, except the one on screen', async () => {
  studio.open('a')
  const phone = await connected(STUDIO)
  await vi.waitFor(() => expect(phone.shown()[0]).toBe('studio app: connected'))
  await phone.api['workspaces.open']({ workspaceId: phone.idOf('studio', 'site') })
  await vi.waitFor(() => expect(phone.shown()[1]).toBe('studio site: connected'))

  studio.goAway()
  await vi.waitFor(() => expect(phone.shown()).toEqual(['studio app: closed', 'studio site: offline']))
  studio.open('a', false)
  studio.opened.length = 0
  studio.down = false
  await phone.api['machines.retryAll']({})
  await vi.waitFor(() => expect(phone.shown()).toEqual(['studio app: closed', 'studio site: connected']))
  expect(studio.opened).toEqual(['b'])
})

it('stays out of a workspace the person closed here, until it is opened here or closed on the computer', async () => {
  studio.open('a')
  const phone = await connected(STUDIO)
  await vi.waitFor(() => expect(phone.shown()[0]).toBe('studio app: connected'))
  await phone.api['workspaces.close']({ workspaceId: phone.idOf('studio', 'app') })
  studio.open('b')
  const reconnect = async () => {
    studio.goAway()
    await vi.waitFor(() => expect(phone.computer('studio').connection.kind).toBe('offline'))
    studio.down = false
    await phone.api['machines.retryAll']({})
    await vi.waitFor(() => expect(phone.shown()[1]).toBe('studio site: connected'))
  }
  await reconnect()
  expect(phone.shown()[0]).toBe('studio app: closed')
  expect(phone.state().workspaces[0].open).toBe(true)

  studio.open('a', false)
  await vi.waitFor(() => expect(phone.state().workspaces[0].open).toBe(false))
  studio.open('a')
  await vi.waitFor(() => expect(phone.shown()[0]).toBe('studio app: connected'))
})

it('knows the settings of a computer that refused this phone at first', async () => {
  let paired = false
  studio = new Computer(STUDIO, 'studio', () => (paired ? null : new RpcError('rejected', 'no', { unpaired: true })))
  const phone = await start()
  await phone.api['machines.pair']({ input: codeOf(STUDIO) })
  const [{ id: machine }] = phone.state().machines
  await vi.waitFor(() => expect(phone.state().machines[0].connection.kind).toBe('refused'))
  const ready = phone.settings.of(machine)!.ready
  paired = true
  await phone.api['machines.retry']({ machine })
  await ready
  expect(phone.state().machines[0].whenClosed).toMatchObject({ choice: 'stop' })
})

it('says that an offline computer cannot be told that this phone forgets it', async () => {
  const phone = await connected(STUDIO)
  studio.goAway()
  await vi.waitFor(() => expect(phone.computer('studio').connection.kind).toBe('offline'))
  const { detail } = await phone.api['machines.forgetWarning']({ machine: phone.computer('studio').id })
  expect(detail).toContain('it cannot be told')
})

it('hides a workspace on this phone, renames and removes one for everyone', async () => {
  const phone = await connected(STUDIO)
  const app = phone.idOf('studio', 'app')
  const site = phone.idOf('studio', 'site')
  expect(await phone.api['workspaces.hideWarning']({ workspaceId: app })).toBeNull()
  expect(await phone.api['workspaces.hide']({ workspaceId: app })).toEqual({ ok: true })
  expect(phone.shown()).toEqual(['studio site: closed'])
  expect(studio.list).toHaveLength(2)
  expect(await phone.api['workspaces.rename']({ workspaceId: site, name: 'Shop' })).toEqual({ ok: true })
  await vi.waitFor(() => expect(phone.shown()).toEqual(['studio Shop: closed']))
  expect(await phone.api['workspaces.removeWarning']({ workspaceId: site })).toEqual({ message: 'Remove Shop from studio?', detail: 'It is removed for every device. Its files stay where they are.' })
  expect(await phone.api['workspaces.remove']({ workspaceId: site })).toEqual({ ok: true })
  expect(studio.list.map((w) => w.id)).toEqual(['a'])

  studio.goAway()
  await vi.waitFor(() => expect(phone.computer('studio').connection.kind).toBe('offline'))
  expect(await phone.api['workspaces.rename']({ workspaceId: app, name: 'x' })).toEqual({ ok: false, message: 'The computer is not connected.' })
})

it('says which open workspace a folder overlaps, so the person can stop or open that one', async () => {
  const phone = await connected(STUDIO)
  studio.setList(studio.list.map((w) => (w.id === 'a' ? { ...w, open: true, work: [{ kind: 'agents', label: 'Claude' }] } : w)))
  vi.spyOn(studio.list, 'find').mockImplementationOnce(() => { throw new RpcError('rejected', 'nested', { nested: { id: 'a', root: '/srv/app', inside: true } }) })
  expect(await phone.api['machines.addFolder']({ machine: phone.computer('studio').id, root: '/srv/app/in' })).toEqual({
    ok: false, message: 'nested',
    overlap: {
      workspaceId: phone.idOf('studio', 'app'), name: 'app', inside: true, message: 'app is still running',
      detail: 'This folder is inside app. It opens when app stops. Still running: Claude. It ends for everyone in the workspace.',
    },
  })
})

it('stops a workspace for everyone, and opens one again that was stopped elsewhere', async () => {
  const phone = await connected(STUDIO)
  const workspaceId = phone.idOf('studio', 'app')
  await phone.api['workspaces.open']({ workspaceId })
  await vi.waitFor(() => expect(phone.shown()[0]).toBe('studio app: connected'))
  studio.close('a')
  await vi.waitFor(() => expect(phone.shown()[0]).toBe('studio app: stopped'))
  await phone.api['workspaces.open']({ workspaceId })
  await vi.waitFor(() => expect(studio.opened).toEqual(['a', 'a']))

  studio.open('a')
  expect(await phone.api['workspaces.stop']({ workspaceId })).toEqual({ ok: true })
  await vi.waitFor(() => expect(phone.state().workspaces[0]).toMatchObject({ open: false, connection: { kind: 'closed' } }))
})

it('finds the workspace a push names when two computers have the same folder', async () => {
  const phone = await connected(STUDIO, LAPTOP)
  const pushed = (machineId: string, workspace: string) => phone.api['workspaces.pushed']({ machineId, workspace })
  expect(await pushed(LAPTOP, 'a')).toBe(phone.idOf('laptop', 'app'))
  expect(await pushed(STUDIO, 'a')).toBe(phone.idOf('studio', 'app'))
  expect(phone.idOf('laptop', 'app')).not.toBe(phone.idOf('studio', 'app'))
  // Not on that computer, and a computer this phone does not know.
  expect(await pushed(STUDIO, 'gone')).toBeNull()
  expect(await pushed('dddddddddddddddd', 'a')).toBeNull()

  // The tapped workspace opens on its own computer only.
  await phone.api['workspaces.open']({ workspaceId: (await pushed(LAPTOP, 'a'))! })
  await vi.waitFor(() => expect(laptop.opened).toEqual(['a']))
  expect(studio.opened).toEqual([])
})

it('waits for a computer to name a workspace this phone has not heard of', async () => {
  const phone = await connected(STUDIO)
  studio.goAway()
  await vi.waitFor(() => expect(phone.computer('studio').connection.kind).toBe('offline'))
  studio.list = [...studio.list, fakeEntry('new', '/srv/new')]
  const found = phone.api['workspaces.pushed']({ machineId: STUDIO, workspace: 'new' })
  studio.down = false
  await phone.api['machines.retryAll']({})
  expect(await found).toBe(phone.idOf('studio', 'new'))
})

it('registers this phone for pushes once per computer, however many workspaces are open', async () => {
  const phone = await connected(STUDIO, LAPTOP)
  await phone.api['push.device']({ target: 'apns:sandbox:ab', key: 'k' })
  for (const { id } of phone.state().workspaces) await phone.api['workspaces.open']({ workspaceId: id })
  await vi.waitFor(() => expect(phone.shown().every((w) => w.endsWith('connected'))).toBe(true))
  expect([studio.pushes, laptop.pushes]).toEqual([['apns:sandbox:ab'], ['apns:sandbox:ab']])
  expect(phone.computer('studio').push).toEqual({ registered: true, blocked: null })

  // Registered and followed again on every connect.
  studio.dropAll()
  await vi.waitFor(() => expect(studio.pushes).toHaveLength(2))
  await vi.waitFor(() => expect(phone.computer('studio').power).toMatchObject({ requested: false }))
})

it('forgets a computer with all its workspaces, and tells it to stop notifying', async () => {
  const phone = await connected(STUDIO, LAPTOP)
  const machine = phone.computer('studio').id
  await phone.api['workspaces.open']({ workspaceId: phone.idOf('studio', 'app') })
  const forgotten = [phone.idOf('studio', 'app'), phone.idOf('studio', 'site')]
  await vi.waitFor(() => expect(phone.shown()[0]).toBe('studio app: connected'))
  studio.outcomes.set('a', { stops: true, otherDevices: [], work: [{ kind: 'agents', label: 'Claude' }] })
  const warning = await phone.api['machines.forgetWarning']({ machine })
  expect(warning.message).toBe('Forget studio?')
  expect(warning.detail).toContain('Forgetting stops app.\nStill running: Claude.')
  expect(warning.detail).not.toContain('cannot be told')
  const { workspaceIds } = await phone.api['machines.forget']({ machine })
  expect(workspaceIds.sort()).toEqual(forgotten.sort())
  expect(phone.shown()).toEqual(['laptop app: closed', 'laptop site: closed'])
  expect(studio.pushes).toEqual(['unregistered'])
  expect(core.connections.getSnapshot()).toEqual([])
  expect(JSON.stringify(await store.get(MACHINES_DOCUMENT))).not.toContain(STUDIO)
})

it('changes what belongs to a computer there, and refuses while it is not connected', async () => {
  const phone = await connected(STUDIO)
  const machine = phone.computer('studio').id
  await vi.waitFor(() => expect(phone.computer('studio').whenClosed).toMatchObject({ choice: 'stop', machineSleeps: false }))
  await phone.api['machines.setWhenClosed']({ machine, choice: 'finish', commands: false })
  await phone.api['push.useCateConnect']({ machine })
  await phone.api['power.set']({ machine, duration: 30 })
  expect(studio.set).toEqual({ keepRunningWhile: ['agents', 'clients'], runtimeNetwork: 'cateConnect' })
  expect(studio.awake).toEqual([30])

  studio.goAway()
  await vi.waitFor(() => expect(phone.computer('studio').connection.kind).toBe('offline'))
  const refused = { ok: false, message: 'The computer is not connected.' }
  expect(await phone.api['machines.setWhenClosed']({ machine, choice: 'always', commands: true })).toEqual(refused)
  expect(await phone.api['machines.addFolder']({ machine, root: '/srv/x' })).toEqual(refused)
})

it('adds a folder of a computer as a workspace there', async () => {
  const phone = await connected(STUDIO)
  const added = await phone.api['machines.addFolder']({ machine: phone.computer('studio').id, root: '/srv/docs' })
  expect(added).toEqual({ ok: true, workspaceId: phone.idOf('studio', 'docs') })
})
