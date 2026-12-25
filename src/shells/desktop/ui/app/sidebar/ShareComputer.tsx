// Sharing a computer, in one button: who can reach it (its network access),
// and which other devices are connected to it now, in a workspace or not.

import { Globe, Share, Wifi } from 'lucide-react'
import type { RuntimeNetwork } from '@runtime/daemon/contract'
import { clientIdentity } from '@client/connections'
import { Tooltip } from '../../kernel/interaction'
import { useMachineSetting } from '../../kernel/settings'
import { useConnectedClients } from '../../runtime/daemon'
import { useUIStore } from '../state/uiStore'
import { DeviceAvatars, type PresentDevice } from './DeviceAvatars'

/** The other devices connected to a machine, each once however many clients
 *  it runs. */
export function useConnectedDevices(machine: string): PresentDevice[] {
  const own = clientIdentity().device.publicKey
  const names = new Map<string, string>()
  for (const { device } of useConnectedClients(machine)) if (device.publicKey !== own) names.set(device.publicKey, device.name)
  return [...names.values()].map((name) => ({ name, attentive: true }))
}

export const connectedLabel = (devices: readonly PresentDevice[]): string => `Connected: ${devices.map((device) => device.name).join(', ')}`

const MODES: Record<RuntimeNetwork, { icon: typeof Share; label: string }> = {
  off: { icon: Share, label: 'Share this computer' },
  sameNetwork: { icon: Wifi, label: 'Shared on this network' },
  cateConnect: { icon: Globe, label: 'Shared from anywhere' },
}

export function ShareComputer({ machine, className = '' }: { machine: string; className?: string }): JSX.Element {
  const network = useMachineSetting(machine, 'runtimeNetwork')
  const devices = useConnectedDevices(machine)
  const { icon: ModeIcon, label: mode } = MODES[network]
  const label = devices.length > 0 ? `${mode}. ${connectedLabel(devices)}` : mode
  return (
    <Tooltip label={label} action="shareComputer" placement="top">
      <button
        type="button"
        aria-label={label}
        data-share-mode={network}
        data-onboarding="share"
        onClick={() => useUIStore.getState().openShareComputer(machine)}
        className={`flex h-6 min-w-6 items-center justify-center gap-1.5 rounded-md px-1 hover:bg-hover hover:text-primary ${network === 'off' ? 'text-muted' : 'text-primary'} ${className}`}
      >
        <ModeIcon size={16} className="shrink-0" />
        {devices.length > 0 && <DeviceAvatars devices={devices} />}
      </button>
    </Tooltip>
  )
}
