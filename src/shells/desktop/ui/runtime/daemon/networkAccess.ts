// Who can reach a machine over the network: the choices, and changing it.

import type { RuntimeNetwork } from '@runtime/daemon/contract'
import { clientUi } from '@kernel/interaction'
import { setMachineSetting } from '../../kernel/settings'

/** Narrowest first. */
export const NETWORK_ACCESS: readonly { value: RuntimeNetwork; label: string; detail: string }[] = [
  { value: 'off', label: 'Off', detail: 'no paired devices' },
  { value: 'sameNetwork', label: 'Nearby', detail: 'same network' },
  { value: 'cateConnect', label: 'Anywhere', detail: 'any network' },
]

const reach = (network: RuntimeNetwork) => NETWORK_ACCESS.findIndex((option) => option.value === network)

/** Sets network access, asking first when the change cuts devices off. */
export async function changeNetwork(machine: string, from: RuntimeNetwork, to: RuntimeNetwork): Promise<void> {
  if (reach(to) < reach(from)) {
    const who = to === 'off'
      ? 'Every paired device disconnects'
      : 'Paired devices that are not on the same network disconnect'
    const ok = await clientUi().confirm(`${who}, this one too if it reaches the computer that way. Only someone on that computer can turn network access back on. Continue?`)
    if (!ok) return
  }
  await setMachineSetting(machine, 'runtimeNetwork', to)
}
