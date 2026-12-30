import { useCallback, useEffect, useRef, useState } from 'react'
import { ChevronDown, Download, LogIn } from 'lucide-react'
import { clientUi } from '@kernel/interaction'
import { agentHooksOn, type AgentCliInfo, type AgentId, type AgentSetupOperation } from '@services/agents/contract'
import { useWorkspace } from '../../kernel/rpc'
import { LoadingState, SearchableBlock, Spinner, Tooltip, Button } from '../../kernel/interaction'
import { useAgentClis } from './useAgentClis'
import { useAgentAvailability } from './useAgentAvailability'
import { AgentMark } from './AgentMark'
import { AgentHookControl, AgentSetupRow, useAgentHookSettings } from './AgentHooksSettings'

function authenticationLabel(auth: AgentCliInfo['authentication']): string {
  if (auth.status === 'signed-out') return 'Not signed in'
  if (auth.status === 'unknown') return 'Account unavailable'
  const identity = auth.email ?? auth.displayName
  return identity ?? `Signed in${auth.method ? ` · ${auth.method}` : ''}`
}

/** The agent CLIs of a computer. Installing and signing in run in a terminal,
 *  so they need a workspace open on it, which also says whether Cate's hooks
 *  run in its folder; only safe identity and progress reach here. */
export function AgentSetupSettings({ machine, workspaceId, onOpenSetupTerminal }: {
  machine: string
  /** A workspace open on the computer, if any. */
  workspaceId: string | null
  /** The app reveals the native setup terminal and dismisses its settings overlay. */
  onOpenSetupTerminal?(panelId: string): Promise<boolean>
}) {
  const runtime = useWorkspace(workspaceId)
  const hooks = useAgentHookSettings(machine, workspaceId)
  const [expanded, setExpanded] = useState<AgentId | null>(null)
  const availability = useAgentAvailability(workspaceId)
  const clis = useAgentClis(machine)
  const [errors, setErrors] = useState<Partial<Record<AgentId, string>>>({})
  const operations: Partial<Record<AgentId, AgentSetupOperation>> = {}
  for (const operation of availability?.snapshot?.operations ?? []) {
    const previous = operations[operation.agentId]
    if (!previous || previous.startedAt < operation.startedAt) operations[operation.agentId] = operation
  }
  const [pending, setPending] = useState<AgentId[]>([])
  const generation = useRef(0)
  const invalidate = useCallback(() => { generation.current++ }, [])

  useEffect(() => {
    setPending([])
    setErrors({})
    setExpanded(null)
    return invalidate
  }, [runtime, invalidate])

  const perform = async (agentId: AgentId, work: () => Promise<unknown>) => {
    const current = generation.current
    setErrors((all) => ({ ...all, [agentId]: undefined }))
    setPending((all) => [...all, agentId])
    try {
      await work()
    } catch (cause) {
      if (generation.current === current) setErrors((all) => ({ ...all, [agentId]: cause instanceof Error ? cause.message : 'Setup failed. Please try again.' }))
    } finally {
      setPending((all) => all.filter((id) => id !== agentId))
    }
  }

  const begin = (agentId: AgentId, action: 'login' | 'install') => perform(agentId, async () => {
    await runtime?.agents.setupBegin({ agentId, action })
  })

  return (
    <SearchableBlock keywords="agents cate integration hooks activity setup install download login account claude codex opencode pi approvals permissions">
      {!clis?.agents && !clis?.error && <LoadingState label="Loading agents" size={14} className="justify-start py-3 text-xs" />}
      {clis?.error && <p role="alert" className="py-2 text-xs text-muted">{clis.error}</p>}
      {hooks.error && <p role="alert" className="py-2 text-xs text-muted">{hooks.error}</p>}
      {clis?.agents?.map((agent) => {
        const operation = operations[agent.agentId]
        const working = pending.includes(agent.agentId) || operation?.status === 'running'
        const installed = agent.installation.status === 'installed'
        const open = expanded === agent.agentId
        const hooksReady = agentHooksOn(hooks.config, agent.agentId)
        const ready = installed && hooksReady && agent.authentication.status !== 'signed-out'
        const hookTrust = !hooksReady ? undefined : hooks.states[agent.agentId]?.hookTrust
        const needsApproval = hookTrust === 'approval-required'
        const status = !installed ? agent.installation.status === 'missing' ? 'Not installed' : 'Unavailable'
          : !hooksReady ? 'Cate integration off' : needsApproval ? 'Cate integration needs approval' : hookTrust === 'unknown' ? 'Cate integration unverified' : ready ? 'Ready' : agent.authentication.status === 'signed-out' ? 'Sign in' : 'Installed'
        const identity = installed ? authenticationLabel(agent.authentication) : null
        return (
          <div key={agent.agentId} data-agent-setup-id={agent.agentId} className="-mx-3 border-b border-subtle px-3 last:border-b-0">
            <h3>
              <button type="button" id={`agent-heading-${agent.agentId}`} aria-label={`${agent.displayName} settings`} aria-expanded={open} aria-controls={`agent-options-${agent.agentId}`} className="flex min-h-14 w-full items-center gap-3 rounded-md py-2 text-left focus-visible:outline focus-visible:outline-2 focus-visible:outline-focus-blue" onClick={() => setExpanded(open ? null : agent.agentId)}>
                <AgentMark agent={agent.agentId} size={22} />
                <span className="min-w-0 flex-1">
                  <span className="flex flex-wrap items-center gap-2">
                    <span className="text-[13px] font-medium text-primary">{agent.displayName}</span>
                    <span className="inline-flex items-center gap-1 text-[10px] text-muted" title={agent.installation.detail}>
                      <span className={`h-1.5 w-1.5 rounded-full ${needsApproval ? 'bg-[var(--activity-orange)]' : ready && hookTrust !== 'unknown' ? 'bg-[var(--git-added)]' : 'bg-current opacity-40'}`} />{status}
                    </span>
                  </span>
                  {identity && <span className="mt-0.5 block truncate text-[11px] font-normal text-muted" title={[identity, agent.authentication.detail].filter(Boolean).join(' · ')}>{identity}{agent.authentication.plan ? ` · ${agent.authentication.plan}` : ''}</span>}
                </span>
                <ChevronDown size={15} className={`shrink-0 text-muted transition-transform ${open ? 'rotate-180' : ''}`} />
              </button>
            </h3>
            {open && <div id={`agent-options-${agent.agentId}`} role="region" aria-labelledby={`agent-heading-${agent.agentId}`} className="pb-1">
              {installed && <AgentSetupRow
                label="Account"
                action={agent.canLogin ? <Button size="sm" disabled={working || !runtime} onClick={() => { void begin(agent.agentId, 'login') }}><LogIn size={12} />{agent.authentication.status === 'signed-in' ? 'Switch account' : 'Sign in'}</Button> : undefined}
              >
                {identity}{agent.authentication.plan ? ` · ${agent.authentication.plan}` : ''}
              </AgentSetupRow>}
              {installed && <AgentHookControl agentId={agent.agentId} name={agent.displayName} controller={hooks} />}
              <AgentSetupRow
                label={installed ? 'Version' : 'Install'}
                action={<span className="flex items-center gap-1.5">
                  {!installed && agent.canInstall && <Button size="sm" disabled={working || !runtime} onClick={() => { void begin(agent.agentId, 'install') }}>Install</Button>}
                  <Tooltip label="Official download"><Button size="sm" aria-label={`${agent.displayName} download`} onClick={() => clientUi().openExternal(agent.downloadUrl)}><Download size={12} />Download</Button></Tooltip>
                </span>}
              >
                {installed ? <span className="font-mono text-[11px]">{agent.installation.version ?? 'unknown'}</span> : agent.installation.detail ?? 'Not installed'}
              </AgentSetupRow>
            </div>}
            {operation && (operation.status === 'running' || operation.status === 'failed') && <div role="status" className="mt-2 flex flex-wrap items-center gap-2 text-xs text-secondary">
              {operation.status === 'running' && <Spinner size={12} />}
              <span>{operation.status === 'running' ? operation.action === 'login' ? 'Signing in' : 'Installing' : operation.message ?? 'Setup failed.'}</span>
              {operation.panelId && onOpenSetupTerminal && <Button size="sm" disabled={pending.includes(agent.agentId)} onClick={() => { void perform(agent.agentId, async () => { if (!await onOpenSetupTerminal(operation.panelId!)) throw new Error('The setup terminal is no longer open. Start setup again to open a new terminal.') }) }}>Open setup terminal</Button>}
              {operation.status === 'running' && <Button size="sm" disabled={pending.includes(agent.agentId)} onClick={() => { void perform(agent.agentId, async () => { await runtime?.agents.setupCancel({ operationId: operation.id }) }) }}>Cancel</Button>}
            </div>}
            {errors[agent.agentId] && <p role="alert" className="mt-2 text-xs text-muted">{errors[agent.agentId]}</p>}
          </div>
        )
      })}
      {!workspaceId && clis?.agents && <p className="py-2 text-xs text-muted">Open a workspace on the computer to install an agent or sign in: both run in a terminal there.</p>}
    </SearchableBlock>
  )
}
