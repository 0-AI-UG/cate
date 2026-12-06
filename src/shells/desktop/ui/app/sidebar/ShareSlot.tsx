// A workspace row's one sharing spot, opening Share on click. It shows one
// thing at a time: who else is in the workspace (architecture 7.6), one small
// avatar per other client with its device's initials; else, while the
// workspace is open beyond its machine, who can join; else, while it is open
// but not shared, a labelled Share button so sharing is easy to find.

import type { MouseEvent } from 'react'
import { Globe, Share, Wifi } from 'lucide-react'
import { Tooltip } from '../../kernel/interaction'
import { useWorkspaceSetting } from '../../kernel/settings'
import { useOtherClients } from '../../client/document'

export const initials = (name: string): string =>
  name.split(/[\s'’-]+/).filter(Boolean).slice(0, 2).map((word) => word[0]!.toUpperCase()).join('') || '?'

const MAX_SHOWN = 3

/** One small avatar per other client, the inattentive ones dimmed. */
export function ClientAvatars({ clients }: { clients: ReturnType<typeof useOtherClients> }): JSX.Element {
  const shown = clients.slice(0, MAX_SHOWN)
  return (
    <span className="flex items-center -space-x-1">
      {shown.map((client) => (
        <span
          key={client.clientId}
          className={`w-4 h-4 rounded-full bg-surface-3 border border-subtle text-[8px] font-semibold leading-none flex items-center justify-center text-secondary ${client.attentive ? '' : 'opacity-60'}`}
        >
          {initials(client.device.name)}
        </span>
      ))}
      {clients.length > MAX_SHOWN && (
        <span className="w-4 h-4 rounded-full bg-surface-3 border border-subtle text-[8px] leading-none flex items-center justify-center text-muted">
          +{clients.length - MAX_SHOWN}
        </span>
      )}
    </span>
  )
}

const SLOT = 'flex-shrink-0 flex items-center justify-center focus:outline-none'

export function ShareSlot({ workspaceId, isOpen, onShare }: {
  workspaceId: string
  isOpen: boolean
  onShare: () => void
}): JSX.Element | null {
  const others = useOtherClients(workspaceId)
  const network = useWorkspaceSetting(isOpen ? workspaceId : null, 'runtimeNetwork')
  const share = (e: MouseEvent) => { e.stopPropagation(); onShare() }

  if (isOpen && others.length > 0) {
    const label = `Also here: ${others.map((client) => client.device.name).join(', ')}`
    return (
      <Tooltip label={label}>
        <button className={SLOT} onClick={share} aria-label={label}>
          <ClientAvatars clients={others} />
        </button>
      </Tooltip>
    )
  }

  if (isOpen && network !== 'off') {
    const Glyph = network === 'cateConnect' ? Globe : Wifi
    const label = network === 'cateConnect' ? 'Shared: paired devices can join from anywhere' : 'Shared: paired devices can join on this network'
    return (
      <Tooltip label={label}>
        <button className={`${SLOT} w-5 h-5 text-primary opacity-90 hover:opacity-100`} onClick={share} aria-label={label}>
          <Glyph size={13} />
        </button>
      </Tooltip>
    )
  }

  if (isOpen) {
    return (
      <Tooltip action="shareWorkspace" label="Share this workspace">
        <button
          className={`${SLOT} h-5 gap-1 rounded px-1 text-[11px] font-medium text-secondary hover:text-primary hover:bg-hover`}
          onClick={share}
          aria-label="Share this workspace"
          data-onboarding="share"
        >
          <Share size={12} className="shrink-0" />
          Share
        </button>
      </Tooltip>
    )
  }

  return null
}
