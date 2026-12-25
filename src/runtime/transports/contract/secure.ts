import { linkOver, type FramePort, type Link } from '@kernel/rpc/contract'
import { secureChannelDuplex, type SecureChannel } from '../../security/contract'

/** The link of a network connection, one frame per Noise-protected message. */
export function secureLink(channel: SecureChannel, accept?: (workspaceId: string, channel: FramePort) => void): Link {
  return linkOver(secureChannelDuplex(channel), 'message', accept)
}

/** The `data` of the hello refusal an unpaired (never paired or removed)
 *  device gets, so its client can offer to pair again. */
export interface UnpairedRefusal {
  unpaired: true
}

export function isUnpairedRefusal(data: unknown): boolean {
  return (data as Partial<UnpairedRefusal> | null | undefined)?.unpaired === true
}
