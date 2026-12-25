// Which workspaces this phone is in. The person opens and closes them; one
// that is open on its computer anyway is joined without a question, so its
// agents show in Threads. A phone sleeps for hours, and connecting to a
// workspace opens it: while a computer is away the phone is only in the
// workspace the person opened last, and joins the others again when they still
// run. One the person closed here stays closed until it is opened here, or
// was closed on its computer in between.

import { machineOf, openTrusted, pairedWorkspaceId } from '@client/machines'
import type { MobileClient } from './boot'

export interface MobileOpening {
  /** The person opens it: asks for trust where that is missing. */
  open(workspaceId: string): Promise<void>
  close(workspaceId: string): void
}

export function createMobileOpening({ machines, connections }: Pick<MobileClient, 'machines' | 'connections'>): MobileOpening {
  let last: string | null = null
  let running = new Set<string>()
  const closed = new Set<string>()

  const enter = async (workspaceId: string, ask: boolean) => {
    const connection = connections.get(workspaceId)
    if (connection?.state.kind === 'stopped') connection.retryNow()
    else await openTrusted({ machines, connections }, workspaceId, { ask })
  }

  const follow = () => {
    for (const { workspaceId, machine } of connections.getSnapshot()) {
      if (workspaceId !== last && !machines.machine(machine.key)?.live) connections.close(workspaceId)
    }
    for (const id of closed) if (machines.machine(machineOf(id))?.live && !machines.get(id)?.open) closed.delete(id)
    const before = running
    running = new Set(machines.getSnapshot().entries.filter((entry) => entry.open).map((entry) => entry.id))
    for (const id of running) if (!before.has(id) && !closed.has(id)) enter(id, false).catch(() => {})
  }
  machines.subscribe(follow)
  follow()

  return {
    async open(workspaceId) {
      last = workspaceId
      closed.delete(workspaceId)
      await enter(workspaceId, true)
    },
    close(workspaceId) {
      if (last === workspaceId) last = null
      closed.add(workspaceId)
      connections.close(workspaceId)
      follow()
    },
  }
}

/** How long a tapped push waits for its computer to name a workspace this
 *  phone has not heard of. */
const PUSHED_MS = 5_000

/** The workspace a push names; null when this phone does not know it. */
export function pushedWorkspace(machines: MobileClient['machines'], machineId: string, workspace: string): Promise<string | null> {
  const id = pairedWorkspaceId(machineId, workspace)
  return new Promise((resolve) => {
    const finish = (found: string | null) => {
      clearTimeout(timer)
      off()
      resolve(found)
    }
    const look = () => {
      const machine = machines.machine(machineOf(id))
      if (machines.get(id)) finish(id)
      else if (!machine || machine.live) finish(null)
    }
    const timer = setTimeout(() => finish(null), PUSHED_MS)
    const off = machines.subscribe(look)
    look()
  })
}
