import { defineSettings, oneOf, setting } from '@kernel/settings/contract/define'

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
    /** The canvas wallpaper: `builtin:<id>`, a managed copy's path, or empty for none. */
    canvasBackgroundImagePath: setting(''),
  },
})
