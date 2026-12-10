import { defineSettings, numberIn, setting } from '@kernel/settings/contract/define'

export const terminalClientSettings = defineSettings({
  scope: 'client',
  keys: {
    terminalFontFamily: setting(''),
    /** 0 follows the editor font size. */
    terminalFontSize: setting(0, numberIn(0, 32, { integer: true })),
    /** Off by default: each blink wakes the compositor. */
    terminalCursorBlink: setting(false),
    terminalOptionIsMeta: setting(true),
  },
})

export const terminalSettings = defineSettings({
  scope: 'workspace',
  keys: {
    /** Empty resolves from $SHELL and the platform at spawn time. */
    defaultShellPath: setting(''),
    /** Lines kept by the headless terminal. */
    terminalScrollback: setting(2000, numberIn(100, 10_000, { integer: true })),
  },
})
