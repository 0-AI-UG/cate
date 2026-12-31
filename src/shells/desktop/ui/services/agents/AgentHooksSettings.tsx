// Cate integration (what connects agent CLIs with Cate), shared by the
// unified Agents settings.
import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import { Toggle } from '../../kernel/interaction'
import { machineSettingsFor, setMachineSetting, useMachineSetting } from '../../kernel/settings'
import {
  agentHooksOn,
  type AgentHookConfig, type AgentId,
} from '@services/agents/contract'

export interface AgentHookController {
  available: boolean
  config: AgentHookConfig
  loading: boolean
  error: string | null
  setOn(agentId: AgentId, on: boolean): Promise<void>
}
function withHooks(config: AgentHookConfig, agentId: AgentId, on: boolean): AgentHookConfig {
  const { [agentId]: _chosen, ...others } = config
  return on ? others : { ...others, [agentId]: 'off' }
}

/** One settings subscription for all of the agent rows. */
export function useAgentHookSettings(machine: string): AgentHookController {
  const config = useMachineSetting(machine, 'agentHookInjection')
  const [settingsReady, setSettingsReady] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const active = useRef(true)

  useEffect(() => {
    active.current = true
    setSettingsReady(false); setError(null)
    const settings = machineSettingsFor(machine)
    let live = true
    void settings?.ready.then(() => { if (live) setSettingsReady(true) })
    return () => { live = false; active.current = false }
  }, [machine])

  const setOn = useCallback(async (agentId: AgentId, on: boolean) => {
    const settings = machineSettingsFor(machine)
    if (!settings) return
    setError(null)
    try {
      await setMachineSetting(machine, 'agentHookInjection', withHooks(settings.get('agentHookInjection'), agentId, on))
    } catch {
      if (active.current) setError('Could not update Cate integration. Try again.')
    }
  }, [machine])
  return { available: settingsReady, config, loading: !settingsReady, error, setOn }
}

/** One row of an expanded agent's settings, laid out like a settings row:
 *  label with its value under it, action on the right. */
export function AgentSetupRow({ label, children, action }: { label: string; children: ReactNode; action?: ReactNode }) {
  return (
    <div className="flex min-h-12 items-center justify-between gap-4 border-t border-subtle py-2">
      <div className="flex min-w-0 flex-col">
        <span className="text-[13px] text-primary">{label}</span>
        <span className="mt-0.5 min-w-0 truncate text-xs text-muted">{children}</span>
      </div>
      {action && <div className="shrink-0">{action}</div>}
    </div>
  )
}

/** The look of every action in an expanded agent's rows. */
export function AgentHookControl({ agentId, name, controller, onChanged }: { agentId: AgentId; name: string; controller: AgentHookController; onChanged?(): void }) {
  const on = agentHooksOn(controller.config, agentId)
  const status = controller.loading ? 'Checking Cate integration' : on ? 'On for new terminals' : 'Off for new terminals'
  const lit = on && !controller.loading
  return (
    <div data-agent-hook-id={agentId}>
      <AgentSetupRow
        label="Cate integration"
        action={
          <Toggle label={`${name} Cate integration`} checked={on} disabled={!controller.available || controller.loading}
            onChange={(next) => { void controller.setOn(agentId, next).then(onChanged) }} />
        }
      >
        <span aria-label={`${name} Cate integration status`} title={status} className="inline-flex items-center gap-1.5">
          <span className="h-1.5 w-1.5 shrink-0 rounded-full" style={{ backgroundColor: lit ? 'var(--git-added)' : 'currentColor', opacity: lit ? 1 : 0.4 }} />
          <span className="truncate">{status}</span>
        </span>
      </AgentSetupRow>
    </div>
  )
}
