import type { MachineProxy } from '@kernel/rpc/contract'
import type { RuntimeClientInfo } from '@runtime/daemon/contract'
import { followStream, useLive, useMachine } from '../../kernel/rpc'

const NONE: readonly RuntimeClientInfo[] = []
const clients = followStream((api: MachineProxy) => api.runtime.clients(undefined, { resume: true }))

/** Every client connected to a machine, live; none until it answered. */
export function useConnectedClients(machine: string): readonly RuntimeClientInfo[] {
  return useLive(useMachine(machine), clients) ?? NONE
}
