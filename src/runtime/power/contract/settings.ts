import { defineSettings, setting } from '@kernel/settings/contract/define'

export const powerSettings = defineSettings({
  scope: 'machine',
  keys: {
    /** A keep-awake request also keeps the screen of the runtime's machine on. */
    keepScreenOn: setting(false),
  },
})
