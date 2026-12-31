// The agent CLIs of the machine: which are installed, their versions and the
// accounts they are signed in to. One per daemon, shared by its workspaces and
// asked in the person's home folder, so no project's configuration runs or
// answers for it.

import { execFile } from 'node:child_process'
import { AGENTS, AGENT_DEFS, type AgentCliInfo, type AgentClisState as MachineClisState, type AgentId } from '../../contract'
import { probeJsonLines } from '../usage/probe'
import { AGENT_SETUP_ADAPTERS, setupAuthentication } from './adapters'

/** How long an answer counts, and how often a watched list is asked again. */
const FRESH_MS = 15_000

/** What the CLIs themselves say; `operations.ts` has the installs. */
export type AgentClisState = Omit<MachineClisState, 'operations'>
export interface SetupProbeResult { stdout: string; stderr?: string; code: number; missing?: boolean }
export interface AgentClisDeps {
  homeDir: string
  env(): NodeJS.ProcessEnv
  /** Tests: avoid invoking real installers, auth or paid endpoints. */
  probe?: (executable: string, args: readonly string[]) => Promise<SetupProbeResult>
  platform?: NodeJS.Platform
}
export interface AgentClis {
  readonly platform: NodeJS.Platform
  state(): AgentClisState
  /** Every CLI, at most 15 s old. Calls share one inspection. */
  inspect(refresh?: boolean): Promise<AgentCliInfo[]>
  info(agentId: AgentId, refresh?: boolean): Promise<AgentCliInfo>
  /** Something changed them (an install, a sign-in): asks again. */
  invalidate(): void
  /** The state now and on every change, kept fresh meanwhile. */
  watch(listener: (state: AgentClisState) => void): () => void
  dispose(): void
}

const record = (v: unknown): Record<string, unknown> => v && typeof v === 'object' && !Array.isArray(v) ? v as Record<string, unknown> : {}

export function createAgentClis(deps: AgentClisDeps): AgentClis {
  const platform = deps.platform ?? process.platform
  const cache = new Map<AgentId, { at: number; info: AgentCliInfo }>()
  const listeners = new Set<(state: AgentClisState) => void>()
  let state: AgentClisState = { agents: null, error: null }
  let inspection: Promise<AgentCliInfo[]> | null = null
  let invalidation = 0
  let checkedAt = 0
  let disposed = false
  let timer: ReturnType<typeof setInterval> | undefined
  const publish = (next: AgentClisState) => {
    state = next
    for (const listener of [...listeners]) listener(next)
  }
  const probe = deps.probe ?? ((executable, args) => new Promise<SetupProbeResult>((resolve) => {
    const windows = platform === 'win32'
    const quote = (value: string) => `'${value.replace(/'/g, "''")}'`
    const binary = windows ? 'powershell.exe' : executable
    const argv = windows ? ['-NoProfile', '-NonInteractive', '-Command', `& ${[executable, ...args].map(quote).join(' ')}`] : [...args]
    execFile(binary, argv, { cwd: deps.homeDir, env: deps.env(), timeout: 8000, maxBuffer: 256 * 1024, windowsHide: true }, (error, stdout, stderr) => resolve({ stdout: String(stdout), stderr: String(stderr), code: error ? typeof error.code === 'number' ? error.code : 1 : 0, missing: (error as NodeJS.ErrnoException | null)?.code === 'ENOENT' }))
  }))
  const infoFor = async (agentId: AgentId, refresh = false): Promise<AgentCliInfo> => {
    const previous = cache.get(agentId)
    if (!refresh && previous && Date.now() - previous.at < FRESH_MS) {
      return previous.info
    }
    const adapter = AGENT_SETUP_ADAPTERS[agentId]
    const command = AGENT_DEFS[agentId].command
    const version = await probe(command, ['--version'])
    const versionText = (version.stdout.trim() || version.stderr || '').trim().split('\n')[0].slice(0, 160)
    const minimum = adapter.minimumVersion?.split('.').map(Number)
    const found = versionText.match(/(?:^|\s)v?(\d+)\.(\d+)\.(\d+)(?:$|\s)/)?.slice(1).map(Number)
    const tooOld = !!minimum && (!found || found[0] < minimum[0] || found[0] === minimum[0] && (found[1] < minimum[1] || found[1] === minimum[1] && found[2] < minimum[2]))
    const installed = !version.missing && version.code === 0 && !tooOld
    let authentication: AgentCliInfo['authentication'] = { status: 'unknown', detail: installed ? 'Account inspection is not available for this CLI.' : 'Install the CLI to inspect its account.' }
    if (installed && adapter.status) {
      const response = await probe(command, adapter.status)
      authentication = setupAuthentication(agentId, response.stdout.trim() || response.stderr || '', response.code)
    }
    const info: AgentCliInfo = {
      agentId, displayName: AGENT_DEFS[agentId].displayName, downloadUrl: adapter.downloadUrl,
      installation: { status: installed ? 'installed' : version.missing ? 'missing' : 'error', ...(installed ? { version: versionText, executable: command } : version.missing ? {} : { detail: tooOld ? `Update this CLI to ${adapter.minimumVersion} or newer for Cate support.` : 'The CLI version check failed.' }) },
      authentication,
      canLogin: installed, canInstall: !!(platform === 'win32' ? adapter.installer.windows : adapter.installer.unix),
    }
    cache.set(agentId, { at: Date.now(), info })
    // Publish native login status first; enrich account metadata in the
    // background for settings and availability menus.
    if (agentId === 'codex' && installed && !deps.probe) {
      void probeJsonLines<Record<string, unknown>>({ command, args: ['app-server'], cwd: deps.homeDir, env: deps.env(),
        converse(send, line) { if (!line) send({ id: 1, method: 'initialize', params: { clientInfo: { name: 'cate_setup', version: '1.0.0' } } }); else if (line.id === 1) { send({ method: 'initialized' }); send({ id: 2, method: 'account/read', params: {} }) } },
        answer(line) { return line.id === 2 ? record(record(line.result).account) : undefined },
      }).then((account) => {
        if (disposed || cache.get(agentId)?.info !== info) return
        const updated = { ...info, authentication: { ...info.authentication, ...setupAuthentication(agentId, JSON.stringify({ account }), 0), status: info.authentication.status } }
        cache.set(agentId, { at: Date.now(), info: updated })
        if (state.agents?.includes(info)) publish({ ...state, agents: state.agents.map((agent) => agent === info ? updated : agent) })
      }).catch(() => { /* Native login status remains authoritative. */ })
    }
    return info
  }
  const refreshInBackground = () => { if (!disposed && listeners.size) void clis.inspect().catch(() => {}) }
  const clis: AgentClis = {
    platform,
    state: () => state,
    info: infoFor,
    inspect(refresh) {
      if (inspection) return inspection
      if (!refresh && state.agents && Date.now() - checkedAt < FRESH_MS) return Promise.resolve(state.agents)
      const initial = invalidation
      inspection = (async () => {
        try {
          while (true) {
            const version = invalidation
            const agents = await Promise.all(AGENTS.map((agent) => infoFor(agent.id, refresh || version !== initial)))
            if (version !== invalidation) continue
            checkedAt = Date.now()
            publish({ agents, error: null })
            return agents
          }
        } catch (error) {
          publish({ ...state, error: 'Could not inspect the agents on this computer. Try refreshing.' })
          throw error
        } finally { inspection = null }
      })()
      return inspection
    },
    invalidate() {
      invalidation++
      cache.clear()
      checkedAt = 0
      refreshInBackground()
    },
    watch(listener) {
      listeners.add(listener)
      listener(state)
      refreshInBackground()
      timer ??= setInterval(refreshInBackground, FRESH_MS)
      return () => {
        listeners.delete(listener)
        if (!listeners.size) { clearInterval(timer); timer = undefined }
      }
    },
    dispose() { disposed = true; clearInterval(timer); listeners.clear() },
  }
  return clis
}
