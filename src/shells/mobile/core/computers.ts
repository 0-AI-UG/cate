// The computers this phone is connected with: what each says about itself
// (keep-awake, what happens when the person closes Cate) and this phone's one
// push registration there, with the core API that connects, changes and
// forgets them.

import type { MachineConnection } from '@client/connections'
import { forgetWarning, overlapOf, pairErrorMessage, pairMachine, stopWorkspaceWarning } from '@client/machines'
import { errorMessage } from '@kernel/interaction'
import { mirrorChannel, type ChannelMirror } from '@kernel/rpc/client'
import type { MachineSettingsMirrors } from '@kernel/settings/client'
import type { MachineSettings } from '@panels/settings'
import { closeChoiceOf, closeChoiceTriggers } from '@runtime/daemon/contract'
import type { PowerState } from '@runtime/power/contract'
import type { PushStatus } from '@runtime/push/contract'
import type { MobileActionResult, MobileCoreMethods, MobileMachine } from '../contract'
import type { MobileClient } from './boot'

export interface PushDevice {
  target: string
  key: string
}

type MachineFacts = Pick<MobileMachine, 'power' | 'whenClosed' | 'push'>

export interface MobileComputers {
  /** What the computer says about itself; nulls while not connected. */
  facts(machine: string): MachineFacts
  /** Where this device's pushes go: registered with every connected computer. */
  setPushDevice(device: PushDevice): void
  /** Reads the push status again (after the computer's network changed). */
  refreshPush(machine: string): void
  subscribe(listener: () => void): () => void
}

interface Live {
  power: PowerState | null
  push: PushStatus | null
  sleeps: boolean
  refreshPush(): void
  detach(): void
}

/** How often push status is read again while pushes are blocked: Cate
 *  Connect registers a moment after network access changes. */
const PUSH_RETRY_MS = 15_000

export function createMobileComputers(client: Pick<MobileClient, 'connections'>, settings: MachineSettingsMirrors<MachineSettings>): MobileComputers {
  const live = new Map<MachineConnection, Live>()
  const listeners = new Set<() => void>()
  let device: PushDevice | null = null

  const changed = () => {
    for (const listener of [...listeners]) listener()
  }

  const attach = (machine: MachineConnection): Live => {
    let power: ChannelMirror<PowerState> | null = null
    let pushTimer: ReturnType<typeof setTimeout> | null = null
    let detached = false
    const entry: Live = {
      power: null,
      push: null,
      // Unknown: worded for a computer that sleeps, as the desktop does.
      sleeps: true,
      refreshPush() {
        if (pushTimer) clearTimeout(pushTimer)
        pushTimer = null
        if (!device || detached) return
        const { target, key } = device
        machine.api.push.register({ target, key }).then((status) => {
          if (detached) return
          entry.push = status
          changed()
          if (status.blocked) pushTimer = setTimeout(entry.refreshPush, PUSH_RETRY_MS)
        }, () => {})
      },
      detach() {
        detached = true
        off()
        power?.dispose()
        if (pushTimer) clearTimeout(pushTimer)
      },
    }

    // On every (re)connect. Keep-awake is opened again too: a stream that
    // failed before its first event (another build, mid-update) stays ended.
    let wasConnected = false
    const onConnection = () => {
      const connected = machine.getState().kind === 'connected'
      if (connected && !wasConnected) {
        power?.dispose()
        power = mirrorChannel(() => machine.api.power.subscribe(undefined, { resume: true }))
        power.subscribe((state) => {
          entry.power = state?.snapshot ?? null
          changed()
        })
        machine.api.runtime.info().then((info) => {
          entry.sleeps = info.machineSleeps ?? true
          changed()
        }, () => {})
        entry.refreshPush()
      }
      wasConnected = connected
    }
    const off = machine.subscribe(onConnection)
    onConnection()
    return entry
  }

  const sync = () => {
    const current = client.connections.getMachines()
    for (const [machine, entry] of live) {
      if (current.includes(machine)) continue
      live.delete(machine)
      entry.detach()
    }
    for (const machine of current) if (!live.has(machine)) live.set(machine, attach(machine))
  }
  client.connections.subscribe(sync)
  sync()

  const find = (key: string) => [...live].find(([machine]) => machine.key === key)

  return {
    facts(key) {
      const [machine, entry] = find(key) ?? []
      const mirror = settings.of(key)
      if (!entry || !mirror?.known() || machine?.getState().kind !== 'connected') return { power: null, whenClosed: null, push: null }
      const triggers = mirror.get('keepRunningWhile')
      return {
        power: entry.power,
        push: entry.push,
        whenClosed: { choice: closeChoiceOf(triggers), commands: triggers.includes('commands'), machineSleeps: entry.sleeps },
      }
    },
    setPushDevice(next) {
      device = next
      for (const entry of live.values()) entry.refreshPush()
    },
    refreshPush: (key) => find(key)?.[1].refreshPush(),
    subscribe(listener) {
      listeners.add(listener)
      const offSettings = settings.subscribe(listener)
      return () => {
        listeners.delete(listener)
        offSettings()
      }
    },
  }
}

type ComputerMethod =
  | 'machines.pair' | 'machines.forget' | 'machines.forgetWarning' | 'machines.retry' | 'machines.retryAll' | 'machines.update'
  | 'machines.setWhenClosed' | 'machines.folders' | 'machines.addFolder'
  | 'power.set' | 'push.device' | 'push.useCateConnect'

type Handlers = {
  [K in ComputerMethod]: (params: MobileCoreMethods[K]['params']) => Promise<MobileCoreMethods[K]['result']>
}

export async function attempt(work: () => Promise<unknown>, words = errorMessage): Promise<MobileActionResult> {
  try {
    await work()
    return { ok: true }
  } catch (error) {
    return { ok: false, message: words(error) }
  }
}

export function createComputerHandlers(client: MobileClient, computers: MobileComputers, settings: MachineSettingsMirrors<MachineSettings>): Handlers {
  const { machines, connections } = client
  const connected = (key: string): MachineConnection => {
    const machine = connections.machine(key)
    if (machine?.getState().kind !== 'connected') throw new Error('The computer is not connected.')
    return machine
  }
  return {
    'machines.pair': ({ input }) => attempt(() => pairMachine(input, { pair: client.pair, machines }), pairErrorMessage),
    async 'machines.forgetWarning'({ machine }) {
      const warning = await forgetWarning(machines, connections, machine)
      if (connections.machine(machine)?.getState().kind === 'connected') return warning
      return { ...warning, detail: `${warning.detail}\n\nThe computer is not connected, so it cannot be told: it keeps sending alerts to this phone until you remove the phone there, in Settings under Devices.` }
    },
    async 'machines.forget'({ machine }) {
      // It would go on notifying a phone that no longer knows it. Leaving
      // waits until it heard.
      const connection = connections.machine(machine)
      if (connection?.getState().kind === 'connected') connection.api.push.unregister().catch(() => {})
      const workspaceIds = machines.getSnapshot().recent.filter((entry) => entry.machine === machine).map((entry) => entry.id)
      await machines.forgetMachine(machine)
      return { workspaceIds }
    },
    async 'machines.retry'({ machine }) {
      connections.machine(machine)?.retryNow()
      return null
    },
    async 'machines.retryAll'() {
      for (const machine of connections.getMachines()) machine.wake()
      return null
    },
    async 'machines.update'({ machine }) {
      const connection = connections.machine(machine)
      const failed = connection ? await client.runtimeUpdates.update(connection) : 'This phone does not know the computer.'
      return failed ? { ok: false, message: failed } : { ok: true }
    },
    'machines.setWhenClosed': ({ machine, choice, commands }) => attempt(async () => {
      connected(machine)
      await settings.of(machine)?.set('keepRunningWhile', closeChoiceTriggers(choice, commands))
    }),
    async 'machines.folders'({ machine, path }) {
      return connected(machine).api.workspaces.listFolders({ path })
    },
    async 'machines.addFolder'({ machine, root }) {
      try {
        connected(machine)
        return { ok: true, workspaceId: await machines.addFolder(machine, root) }
      } catch (error) {
        const message = errorMessage(error)
        const overlap = overlapOf(error, machine)
        if (!overlap) return { ok: false, message }
        const { workspaceId, name, inside } = overlap
        const { detail } = await stopWorkspaceWarning(machines, workspaceId)
        return { ok: false, message, overlap: { workspaceId, name, inside, message: overlap.title, detail: `${overlap.message} ${detail}` } }
      }
    },
    'power.set': ({ machine, duration }) => attempt(() => connected(machine).api.power.set({ duration })),
    async 'push.device'(device) {
      computers.setPushDevice(device)
      return null
    },
    async 'push.useCateConnect'({ machine }) {
      const result = await attempt(() => connected(machine).api.settings.set({ key: 'runtimeNetwork', value: 'cateConnect' }))
      computers.refreshPush(machine)
      return result
    },
  }
}
