// Who else is in a workspace, on its row: one small avatar per other device
// with its initials, the inattentive ones dimmed. A workspace not open here
// shows whom its machine says is in it.

import type { WorkspaceEntry } from '@client/machines'
import { clientIdentity } from '@client/connections'
import { Tooltip } from '../../kernel/interaction'
import { useOtherClients } from '../../client/document'

const initials = (name: string): string =>
  name.split(/[\s'’-]+/).filter(Boolean).slice(0, 2).map((word) => word[0]!.toUpperCase()).join('') || '?'

const MAX_SHOWN = 3
const AVATAR = 'w-4 h-4 rounded-full bg-surface-3 border border-subtle text-[8px] leading-none flex items-center justify-center'

export function WorkspaceVisitors({ entry }: { entry: WorkspaceEntry }): JSX.Element | null {
  const clients = useOtherClients(entry.id)
  const others = clients.length > 0
    ? clients.map((client) => ({ name: client.device.name, attentive: client.attentive }))
    : entry.devices.filter((device) => device.publicKey !== clientIdentity().device.publicKey).map((device) => ({ name: device.name, attentive: true }))
  if (others.length === 0) return null
  const label = `Also here: ${others.map((other) => other.name).join(', ')}`
  return (
    <Tooltip label={label}>
      <span role="img" aria-label={label} className="flex flex-shrink-0 items-center -space-x-1">
        {others.slice(0, MAX_SHOWN).map((other, index) => (
          <span key={index} className={`${AVATAR} font-semibold text-secondary ${other.attentive ? '' : 'opacity-60'}`}>{initials(other.name)}</span>
        ))}
        {others.length > MAX_SHOWN && <span className={`${AVATAR} text-muted`}>+{others.length - MAX_SHOWN}</span>}
      </span>
    </Tooltip>
  )
}
