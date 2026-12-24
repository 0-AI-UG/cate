import { defineSettings, everyItem, numberIn, oneOf, setting } from '@kernel/settings/contract/define'
import { MAX_SPOTS } from '@workspace/canvas/contract'
import { isSshMachine, type SshMachine } from '@runtime/daemon/contract/ssh'

export const desktopSettings = defineSettings({
  scope: 'client',
  keys: {
    warnBeforeQuit: setting(false),
    /** Offer GitHub pre-releases to the auto-updater. */
    betaUpdatesEnabled: setting(false),
    /** Works around GPU glyph-atlas corruption; applies after restart. */
    disableGpuRasterization: setting(false),
  },
})

// The desktop UI's own settings.

export type CanvasGridStyle = 'dots' | 'lines' | 'none'

export const canvasSettings = defineSettings({
  scope: 'client',
  keys: {
    canvasGridStyle: setting<CanvasGridStyle>('lines', oneOf('dots', 'lines', 'none')),
    /** Hold Alt during a drag or resize to bypass. */
    snapToGrid: setting(false),
    /** How many numbered spots a new thing is offered: 1 places it at the best
     *  one at once, 0 leaves the spot to the person. */
    placementSpots: setting(MAX_SPOTS, numberIn(0, MAX_SPOTS, { integer: true })),
    /** The canvas wallpaper: `builtin:<id>`, a managed copy's path, or empty for none. */
    canvasBackgroundImagePath: setting(''),
  },
})

export const sidebarSettings = defineSettings({
  scope: 'client',
  keys: {
  },
})

/** Machines this device sets workspaces up on over SSH (Settings → "Machines"). */
export const remoteMachineSettings = defineSettings({
  scope: 'client',
  keys: {
    sshMachines: setting<SshMachine[]>([], everyItem(isSshMachine)),
  },
})
