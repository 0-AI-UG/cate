// Other devices that are here now: one small avatar per device with its
// initials, the inattentive ones dimmed.

const initials = (name: string): string =>
  name.split(/[\s'’-]+/).filter(Boolean).slice(0, 2).map((word) => word[0]!.toUpperCase()).join('') || '?'

const MAX_SHOWN = 3
const AVATAR = 'w-4 h-4 rounded-full bg-surface-3 border border-subtle text-[8px] leading-none flex items-center justify-center'

export interface PresentDevice { name: string; attentive: boolean }

export function DeviceAvatars({ devices }: { devices: readonly PresentDevice[] }): JSX.Element {
  return (
    <span className="flex flex-shrink-0 items-center -space-x-1">
      {devices.slice(0, MAX_SHOWN).map((device, index) => (
        <span key={index} className={`${AVATAR} font-semibold text-secondary ${device.attentive ? '' : 'opacity-60'}`}>{initials(device.name)}</span>
      ))}
      {devices.length > MAX_SHOWN && <span className={`${AVATAR} text-muted`}>+{devices.length - MAX_SHOWN}</span>}
    </span>
  )
}
