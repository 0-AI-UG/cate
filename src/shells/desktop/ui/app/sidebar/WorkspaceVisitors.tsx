// Who else is in a workspace, on its row. A workspace not open here shows whom
// its machine says is in it.

import type { WorkspaceEntry } from '@client/machines'
import { clientIdentity } from '@client/connections'
import { Tooltip } from '../../kernel/interaction'
import { useOtherClients } from '../../client/document'
import { DeviceAvatars } from './DeviceAvatars'

export function WorkspaceVisitors({ entry }: { entry: WorkspaceEntry }): JSX.Element | null {
  const clients = useOtherClients(entry.id)
  const others = clients.length > 0
    ? clients.map((client) => ({ name: client.device.name, attentive: client.attentive }))
    : entry.devices.filter((device) => device.publicKey !== clientIdentity().device.publicKey).map((device) => ({ name: device.name, attentive: true }))
  if (others.length === 0) return null
  const label = `Also here: ${others.map((other) => other.name).join(', ')}`
  return (
    <Tooltip label={label}>
      <span role="img" aria-label={label}><DeviceAvatars devices={others} /></span>
    </Tooltip>
  )
}
