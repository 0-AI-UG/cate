import { defineSettings, oneOf, setting } from '@kernel/settings/contract/define'

export type RuntimeNetwork = 'off' | 'sameNetwork' | 'cateConnect'

export const runtimeSettings = defineSettings({
  scope: 'machine',
  keys: {
    runtimeNetwork: setting<RuntimeNetwork>('off', oneOf('off', 'sameNetwork', 'cateConnect')),
  },
})
