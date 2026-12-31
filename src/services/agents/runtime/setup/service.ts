// Which agents a workspace can start: the machine's CLIs (`clis.ts`) with
// whether Cate's hooks run in its folder. It also runs the machine's installs and
// sign-ins (`operations.ts`) that were started here, in a terminal of its own.

import path from 'node:path'
import { writeFileAtomic } from '@kernel/state/node'
import { mkdir } from 'node:fs/promises'
import { RpcError } from '@kernel/rpc/contract'
import { AGENT_DEFS, isAgentId, type AgentAvailability, type AgentId, type AgentTypeInfo, type AgentSetupInfo, type AgentSetupOperation, type AgentSetupSnapshot } from '../../contract'
import type { AgentStartPorts } from '../start'
import type { AgentTerminalService } from '../terminal'
import type { TrustGate } from '../core'
import { AGENT_SETUP_ADAPTERS } from './adapters'
import type { AgentClis } from './clis'
import type { AgentSetupOperations } from './operations'

export const AGENT_SETUP_LAUNCH = 'agents.setup'
const record = (v: unknown): Record<string, unknown> => v && typeof v === 'object' && !Array.isArray(v) ? v as Record<string, unknown> : {}
export interface AgentSetupDeps {
  /** The workspace's id on its machine. */
  workspaceId: string
  root: string
  agentsDir: string
  clis: AgentClis
  setups: AgentSetupOperations
  trust: TrustGate
  start: AgentStartPorts
  terminal: AgentTerminalService
  enable?(agentId: AgentId): Promise<void>
  hooksReady?(agentId: AgentId): Promise<boolean>
}
export interface AgentSetupService {
  types(): Promise<AgentTypeInfo[]>
  invalidate(): void
  watch(listener: (state: AgentAvailability) => void): () => void
  inspect(refresh?: boolean): Promise<AgentSetupSnapshot>
  begin(input: { agentId: AgentId; action: 'login' | 'install' }): Promise<AgentSetupOperation>
  dispose(): void
}
export function createAgentSetup(deps: AgentSetupDeps): AgentSetupService {
  const { clis: { platform }, setups } = deps
  const terminalIds = new Map<string, string>()
  const requireAgent = (agentId: AgentId) => { if (!isAgentId(agentId)) throw new RpcError('rejected', 'Unsupported agent.') }
  const detach = setups.attach(deps.workspaceId, (id) => {
    const terminalId = [...terminalIds].find(([operation]) => operation === id)?.[1]
    if (!terminalId) return
    if (deps.terminal.kill) deps.terminal.kill(terminalId)
    else deps.terminal.write(terminalId, '\x03')
  })
  const offEnv = deps.terminal.registerEnvContributor((spawn) => {
    if (spawn.launch?.kind === AGENT_SETUP_LAUNCH) {
      const id = record(spawn.launch.params).operationId
      if (typeof id === 'string') terminalIds.set(id, spawn.terminalId)
    }
  })
  const offExit = deps.terminal.onExit((terminalId, exitCode) => {
    for (const [id, terminal] of terminalIds) if (terminal === terminalId) { terminalIds.delete(id); setups.finish(id, exitCode === 0 ? 'completed' : 'failed', exitCode === 0 ? 'Refresh to see the updated agent status.' : 'The setup command exited without completing. Open its terminal for details.') }
  })
  const offLaunch = deps.terminal.registerLaunchIntent(AGENT_SETUP_LAUNCH, async (params) => {
    deps.trust.requireTrusted()
    const id = record(params).operationId
    const op = typeof id === 'string' ? setups.get(id) : undefined
    if (!op || op.status !== 'running') throw new RpcError('rejected', 'Setup operation is no longer active.')
    const adapter = AGENT_SETUP_ADAPTERS[op.agentId]
    const command = op.action === 'login' ? { executable: AGENT_DEFS[op.agentId].command, args: [...adapter.login] } : platform === 'win32' ? adapter.installer.windows : adapter.installer.unix
    if (!command) throw new RpcError('rejected', 'Use the official download for this platform.')
    if (op.action === 'login' && adapter.loginExtension) {
      const directory = path.join(deps.agentsDir, 'setup')
      await mkdir(directory, { recursive: true, mode: 0o700 })
      const extension = path.join(directory, `${op.id}.js`)
      await writeFileAtomic(extension, adapter.loginExtension, { mode: 0o600 })
      if (setups.get(op.id)?.status !== 'running') throw new RpcError('rejected', 'Setup operation is no longer active.')
      return { command: { ...command, args: [...command.args, '--extension', extension] } }
    }
    return { command }
  })
  let availability: AgentAvailability = { snapshot: null, types: [], refreshing: false, error: null }
  const listeners = new Set<(state: AgentAvailability) => void>()
  let inspection: Promise<AgentSetupSnapshot> | null = null
  let invalidation = 0
  let checkedAt = 0
  let disposed = false
  let offClis: (() => void) | undefined
  const publish = (next: AgentAvailability) => {
    availability = next
    for (const listener of [...listeners]) listener(next)
  }
  const typesFor = (agents: AgentSetupInfo[]) => agents.map((agent) => {
    const setupReason = agent.installation.status !== 'installed' ? 'Install this CLI in Agents settings.' : agent.authentication.status === 'signed-out' ? 'Sign in to this CLI in Agents settings.' : !agent.hooksReady ? 'Enable this agent in Agents settings.' : undefined
    return { agentId: agent.agentId, displayName: agent.displayName, ready: !setupReason, ...(setupReason ? { setupReason } : {}) }
  })
  const refreshInBackground = () => { if (!disposed && listeners.size) void service.inspect().catch(() => {}) }
  const service: AgentSetupService = {
    async types() { await service.inspect(); return availability.types },
    invalidate() {
      invalidation++
      checkedAt = 0
      refreshInBackground()
    },
    watch(listener) {
      deps.trust.requireTrusted()
      listeners.add(listener)
      listener(availability)
      // The machine asks its CLIs again while it is watched; every answer
      // looks at the workspace's folder again too.
      offClis ??= deps.clis.watch(() => { checkedAt = 0; refreshInBackground() })
      return () => {
        listeners.delete(listener)
        if (!listeners.size) { offClis?.(); offClis = undefined }
      }
    },
    inspect(refresh) {
      try { deps.trust.requireTrusted() } catch (error) { return Promise.reject(error) }
      if (inspection) return inspection
      if (!refresh && availability.snapshot && Date.now() - checkedAt < 15_000) return Promise.resolve(availability.snapshot)
      publish({ ...availability, refreshing: true, error: null })
      inspection = (async () => {
        try {
          while (true) {
            const version = invalidation
            const clis = await deps.clis.inspect(refresh)
            const agents = await Promise.all(clis.map(async (cli) => ({ ...cli, hooksReady: await deps.hooksReady?.(cli.agentId) ?? false })))
            const snapshot: AgentSetupSnapshot = { agents }
            const types = typesFor(snapshot.agents)
            // The CLIs changed while the folder was looked at: again.
            if (version !== invalidation || clis !== deps.clis.state().agents) continue
            checkedAt = Date.now()
            publish({ snapshot, types, refreshing: false, error: null })
            return snapshot
          }
        } catch (error) {
          publish({ ...availability, refreshing: false, error: 'Could not inspect the agents on this computer. Try refreshing.' })
          throw error
        } finally { inspection = null }
      })()
      return inspection
    },
    async begin(input) {
      deps.trust.requireTrusted(); requireAgent(input.agentId)
      if (input.action !== 'install' && input.action !== 'login') throw new RpcError('rejected', 'Unsupported setup action.')
      const ongoing = setups.running(input.agentId)
      if (ongoing) return ongoing
      const info = await deps.clis.info(input.agentId, true)
      if (!(input.action === 'login' ? info.canLogin : info.canInstall)) throw new RpcError('rejected', input.action === 'login' ? 'Install the CLI before signing in.' : 'Use the official download for this platform.')
      await deps.enable?.(input.agentId)
      const message = input.action === 'login' ? AGENT_SETUP_ADAPTERS[input.agentId].loginHint : undefined
      const { operation: op, created } = await setups.start({ workspaceId: deps.workspaceId, ...input, message })
      if (!created) return op
      try {
        const panelId = await deps.start.terminals.create({ cwd: deps.root, title: `${input.action === 'login' ? 'Sign in to' : 'Install'} ${info.displayName}`, launch: { kind: AGENT_SETUP_LAUNCH, params: { operationId: op.id } }, placement: {} })
        setups.showIn(op.id, panelId)
      } catch { setups.finish(op.id, 'failed', 'The setup terminal could not be started.') }
      return setups.get(op.id) ?? op
    },
    dispose() { disposed = true; offClis?.(); listeners.clear(); offEnv(); offExit(); offLaunch(); offSetups(); detach() },
  }
  // One that ended, in any workspace, may have changed what can start here.
  const offSetups = setups.subscribe(() => service.invalidate())
  const refreshAfter = <Args extends unknown[], Result>(work: (...args: Args) => Promise<Result>) => async (...args: Args): Promise<Result> => {
    try { return await work(...args) }
    finally { service.invalidate() }
  }
  service.begin = refreshAfter(service.begin)
  return service
}
