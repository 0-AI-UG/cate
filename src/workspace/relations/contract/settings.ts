import { defineSettings, setting } from '@kernel/settings/contract/define'

export const relationSettings = defineSettings({
  scope: 'workspace',
  keys: {
    panelRelationsEnabled: setting(true),
  },
})
