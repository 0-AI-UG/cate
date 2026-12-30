// The installs and sign-ins of the machine's agent CLIs, one record for all
// its workspaces: a CLI is set up once at a time, whoever asks. Each runs in a
// terminal of one workspace, which attaches here to say how to stop it.

import { randomUUID } from 'node:crypto'
import { createJsonStateFile } from '@kernel/state/node'
import { RpcError } from '@kernel/rpc/contract'
import { isAgentId, type AgentSetupOperation } from '../../contract'

const KEPT = 30
const STOPPED = 'Cate stopped before this finished. Refresh account status before trying again.'
const CLOSED = 'The workspace closed before this finished. Refresh account status before trying again.'

export interface AgentSetupOperations {
  /** Newest first. */
  list(): AgentSetupOperation[]
  get(id: string): AgentSetupOperation | undefined
  running(agentId: AgentSetupOperation['agentId']): AgentSetupOperation | undefined
  /** Records a new one, on disk before its terminal starts; the running one
   *  of that CLI instead when there is one. */
  start(request: Pick<AgentSetupOperation, 'workspaceId' | 'agentId' | 'action' | 'message'>): Promise<{ operation: AgentSetupOperation; created: boolean }>
  showIn(id: string, panelId: string): void
  /** Does nothing once it ended. */
  finish(id: string, status: Exclude<AgentSetupOperation['status'], 'running'>, message?: string): void
  cancel(id: string): void
  /** A workspace that can run them; `stop` ends one's terminal. What still
   *  runs there when it detaches has failed. */
  attach(workspaceId: string, stop: (id: string) => void): () => void
  subscribe(listener: () => void): () => void
  dispose(): void
}

const record = (v: unknown): Record<string, unknown> => v && typeof v === 'object' && !Array.isArray(v) ? v as Record<string, unknown> : {}

function normalize(value: unknown): { operations: AgentSetupOperation[] } {
  const { operations } = record(value)
  return {
    operations: (Array.isArray(operations) ? operations : []).filter((raw): raw is AgentSetupOperation => {
      const op = record(raw)
      return typeof op.id === 'string' && typeof op.workspaceId === 'string' && isAgentId(op.agentId) && (op.action === 'login' || op.action === 'install')
        && typeof op.startedAt === 'string' && ['running', 'completed', 'failed', 'cancelled'].includes(String(op.status))
    }),
  }
}

/** `onFinished`: one ended, so the CLIs may have changed. */
export function createAgentSetupOperations(deps: { file: string; onFinished(): void }): AgentSetupOperations {
  const state = createJsonStateFile({ file: deps.file, defaults: { operations: [] as AgentSetupOperation[] }, normalize, mode: 0o600 })
  state.load()
  const listeners = new Set<() => void>()
  const stops = new Map<string, (id: string) => void>()
  const list = () => state.get().operations
  const write = (operations: AgentSetupOperation[]) => {
    state.update(() => ({ operations: operations.slice(0, KEPT) }))
    for (const listener of [...listeners]) listener()
  }
  const patch = (id: string, change: Partial<AgentSetupOperation>) => write(list().map((op) => op.id === id ? { ...op, ...change } : op))
  const get = (id: string) => list().find((op) => op.id === id)
  const running = (agentId: AgentSetupOperation['agentId']) => list().find((op) => op.agentId === agentId && op.status === 'running')
  const finish: AgentSetupOperations['finish'] = (id, status, message) => {
    if (get(id)?.status !== 'running') return
    patch(id, { status, ...(message ? { message } : {}) })
    deps.onFinished()
  }
  // Nothing outlives the daemon that ran it.
  if (list().some((op) => op.status === 'running')) write(list().map((op) => op.status === 'running' ? { ...op, status: 'failed', message: STOPPED } : op))
  return {
    list,
    get,
    running,
    async start({ workspaceId, agentId, action, message }) {
      const ongoing = running(agentId)
      if (ongoing) return { operation: ongoing, created: false }
      const operation: AgentSetupOperation = { id: randomUUID(), workspaceId, agentId, action, status: 'running', ...(message ? { message } : {}), startedAt: new Date().toISOString() }
      write([operation, ...list()])
      await state.flushDurable()
      return { operation, created: true }
    },
    showIn: (id, panelId) => patch(id, { panelId }),
    finish,
    cancel(id) {
      const op = get(id)
      if (!op) throw new RpcError('gone', 'This setup is no longer known.')
      if (op.status !== 'running') return
      finish(id, 'cancelled')
      stops.get(op.workspaceId)?.(id)
    },
    attach(workspaceId, stop) {
      stops.set(workspaceId, stop)
      return () => {
        if (stops.get(workspaceId) === stop) stops.delete(workspaceId)
        for (const op of list()) if (op.workspaceId === workspaceId) finish(op.id, 'failed', CLOSED)
      }
    },
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    dispose() { listeners.clear(); state.dispose() },
  }
}
