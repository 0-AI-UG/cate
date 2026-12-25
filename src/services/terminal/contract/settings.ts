import { defineSettings, setting } from '@kernel/settings/contract/define'

export const terminalClientSettings = defineSettings({
  scope: 'client',
  keys: {
    terminalOptionIsMeta: setting(true),
  },
})

/** Lines a terminal keeps, on the runtime and in a desktop view. */
export const TERMINAL_SCROLLBACK = 2000

export const terminalSettings = defineSettings({
  scope: 'machine',
  keys: {
    /** Empty resolves from $SHELL and the platform at spawn time. */
    defaultShellPath: setting(''),
  },
})
