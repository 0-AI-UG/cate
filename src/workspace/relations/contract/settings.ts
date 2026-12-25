import { defineSettings, setting } from '@kernel/settings/contract/define'

export const relationSettings = defineSettings({
  scope: 'machine',
  keys: {
    panelRelationsEnabled: setting(true),
  },
})
