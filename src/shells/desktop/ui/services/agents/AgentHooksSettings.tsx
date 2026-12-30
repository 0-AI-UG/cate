// Cate integration (the hooks Cate installs for agent CLIs), shared by the
// unified Agents settings.
// Native approval policy is inspected, never changed here.
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { useWorkspace } from '../../kernel/rpc'
import { Toggle } from '../../kernel/interaction'
import { machineSettingsFor, setMachineSetting, useMachineSetting } from '../../kernel/settings'
import {
  AGENTS, AGENT_DEFS, AGENT_APPROVAL_DETECTION, agentHooksOn,
  type AgentApprovalDetection, type AgentDef, type AgentHookAgentState, type AgentHookConfig, type AgentId,
} from '@services/agents/contract'

const APPROVAL_LABELS = { automatic: 'Automatic', manual: 'Manual', unknown: 'Unknown' } as const

export interface AgentHookRow {
  agent: AgentDef
  folderPresent: boolean
  injected: boolean
  hookTrust?: AgentHookAgentState['hookTrust']
  approvalDetection: AgentApprovalDetection
}
export interface AgentHookController {
  available: boolean
  config: AgentHookConfig
  rows: AgentHookRow[]
  states: Partial<Record<AgentId, AgentHookRow>>
  loading: boolean
  error: string | null
  refresh(): Promise<void>
  setOn(agentId: AgentId, on: boolean): Promise<void>
}
function agentHookRows(live: readonly AgentHookAgentState[]): AgentHookRow[] {
  const byId = new Map(live.map((state) => [state.agentId, state]))
  return AGENTS.map((agent) => ({ agent, folderPresent: byId.get(agent.id)?.folderPresent ?? false, injected: byId.get(agent.id)?.injected ?? false, hookTrust: byId.get(agent.id)?.hookTrust, approvalDetection: byId.get(agent.id)?.approvalDetection ?? AGENT_APPROVAL_DETECTION[agent.id] }))
}
function agentHookStatus(row: AgentHookRow, config: AgentHookConfig): string {
  if (!agentHooksOn(config, row.agent.id)) return 'Off for new terminals'
  if (row.injected && row.hookTrust === 'approval-required') return 'Cate integration needs approval'
  if (row.injected && row.hookTrust === 'unknown') return 'Cate integration installed; approval could not be checked'
  return row.injected ? 'Cate integration installed' : 'Installs when a terminal opens'
}
function withHooks(config: AgentHookConfig, agentId: AgentId, on: boolean): AgentHookConfig {
  const { [agentId]: _chosen, ...others } = config
  return on ? others : { ...others, [agentId]: 'off' }
}

/** One settings subscription and one inspection for all of the agent rows:
 *  the machine's choices, and what they come to in a workspace open on it, if any. */
export function useAgentHookSettings(machine: string, workspaceId: string | null): AgentHookController {
  const runtime = useWorkspace(workspaceId)
  const [rows, setRows] = useState(() => agentHookRows([]))
  const config = useMachineSetting(machine, 'agentHookInjection')
  const [inspecting, setInspecting] = useState(false)
  const [settingsReady, setSettingsReady] = useState(false)
  const [inspectionError, setInspectionError] = useState<string | null>(null)
  const [writeError, setWriteError] = useState<string | null>(null)
  const generation = useRef(0)
  const active = useRef(true)

  useEffect(() => {
    active.current = true
    setSettingsReady(false); setWriteError(null)
    const settings = machineSettingsFor(machine)
    let live = true
    void settings?.ready.then(() => { if (live) setSettingsReady(true) })
    return () => { live = false; active.current = false }
  }, [machine])

  const refresh = useCallback(async () => {
    const request = ++generation.current
    setInspectionError(null)
    if (!runtime) { setRows(agentHookRows([])); setInspecting(false); return }
    setInspecting(true)
    try {
      const states = await runtime.agents.inspectHooks({})
      if (active.current && generation.current === request) setRows(agentHookRows(states))
    } catch {
      if (active.current && generation.current === request) setInspectionError('Could not check Cate integration. Refresh agents to try again.')
    } finally {
      if (active.current && generation.current === request) setInspecting(false)
    }
  }, [runtime])
  const invalidateInspection = useCallback(() => { generation.current++ }, [])
  useEffect(() => { void refresh(); return invalidateInspection }, [refresh, invalidateInspection])

  const setOn = useCallback(async (agentId: AgentId, on: boolean) => {
    const settings = machineSettingsFor(machine)
    if (!settings) return
    setWriteError(null)
    try {
      await setMachineSetting(machine, 'agentHookInjection', withHooks(settings.get('agentHookInjection'), agentId, on))
    } catch {
      if (active.current) setWriteError('Could not update Cate integration. Try again.')
    }
  }, [machine])
  const states = useMemo(() => Object.fromEntries(rows.map((row) => [row.agent.id, row])), [rows])
  return { available: settingsReady, config, rows, states, loading: inspecting || !settingsReady, error: inspectionError ?? writeError, refresh, setOn }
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
  const row = controller.states[agentId] ?? { agent: AGENT_DEFS[agentId], folderPresent: false, injected: false, approvalDetection: AGENT_APPROVAL_DETECTION[agentId] }
  const on = agentHooksOn(controller.config, agentId)
  const status = controller.loading ? 'Checking Cate integration' : agentHookStatus(row, controller.config)
  const installed = on && row.injected && !controller.loading && (!row.hookTrust || row.hookTrust === 'trusted')
  const needsApproval = on && row.injected && row.hookTrust === 'approval-required' && !controller.loading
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
          <span className="h-1.5 w-1.5 shrink-0 rounded-full" style={{ backgroundColor: needsApproval ? 'var(--activity-orange)' : installed ? 'var(--git-added)' : 'currentColor', opacity: needsApproval || installed ? 1 : 0.4 }} />
          <span className="truncate">{status}</span>
        </span>
      </AgentSetupRow>
      {needsApproval && <p role="status" className="pb-2 text-[11px] text-muted">In the Codex terminal, open <code>/hooks</code> and approve Cate integration, then send a message.</p>}
      {row.hookTrust === 'unknown' && on && <p className="pb-2 text-[11px] text-muted">Open <code>/hooks</code> in Codex to check whether Cate integration needs approval.</p>}
      {row.approvalDetection.source === 'config' && !controller.loading && (
        <div title={row.approvalDetection.detail}>
          <AgentSetupRow label="Approvals">{APPROVAL_LABELS[row.approvalDetection.mode]}</AgentSetupRow>
        </div>
      )}
    </div>
  )
}
