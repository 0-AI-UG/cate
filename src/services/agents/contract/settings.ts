import { defineSettings, everyValue, setting } from '@kernel/settings/contract/define'
import type { AgentHookMode } from './hookModes'
import type { AgentId } from './registry'

export const agentSettings = defineSettings({
  scope: 'machine',
  keys: {
    /** Whether each agent works with Cate; a missing one does. */
    agentHookInjection: setting<Partial<Record<AgentId, AgentHookMode>>>(
      {},
      everyValue((mode) => mode === 'on' || mode === 'off'),
    ),
  },
})
