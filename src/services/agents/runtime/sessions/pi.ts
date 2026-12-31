import path from 'node:path'
import { readdir } from 'node:fs/promises'
import type { AgentConversationMessage, AgentFilePreview, AgentSubagent } from '../../contract'
import { parseJsonLine, recordedCost, tokenCount } from '../usage/records'
import { exists, firstInWorkspaceBuckets, forEachJsonlRecord, isoTimestamp, object } from './storeFiles'
import type { AgentSessionContext, AgentSessionStore, AgentUsageLineParser, AgentUsageRecord } from './types'

async function locate({ session, homeDir }: AgentSessionContext): Promise<string | null> {
  if (session.transcriptPath && await exists(session.transcriptPath)) return session.transcriptPath
  return firstInWorkspaceBuckets(path.join(homeDir, '.pi/agent/sessions'), session.sessionId, async (directory) => {
    const names = await readdir(directory)
    const name = names.find((name) => name.endsWith(`_${session.sessionId}.jsonl`))
    return name ? path.join(directory, name) : null
  })
}

function textOf(content: unknown): string {
  if (typeof content === 'string') return content
  return Array.isArray(content) ? content.flatMap((block) => {
    const value = object(block)
    return value?.type === 'text' && typeof value.text === 'string' ? [value.text] : []
  }).join('\n') : ''
}

async function title(context: AgentSessionContext): Promise<string | null> {
  const file = await locate(context)
  if (!file) return null
  let name: string | null = null
  let firstPrompt: string | null = null
  await forEachJsonlRecord(file, (entry) => {
    if (entry.type === 'session_info' && typeof entry.name === 'string') name = entry.name.trim() || null
    const message = object(entry.message)
    if (entry.type === 'message' && message?.role === 'user' && !firstPrompt) firstPrompt = textOf(message.content).trim() || null
  })
  return name ?? firstPrompt
}

/** The entries of the session's current branch, oldest first. */
async function branchOf(context: AgentSessionContext): Promise<Record<string, unknown>[] | null> {
  const file = await locate(context)
  if (!file) return null
  const entries = new Map<string, Record<string, unknown>>()
  let last: string | null = null
  if (!await forEachJsonlRecord(file, (entry) => {
    if (entry.type !== 'session' && typeof entry.id === 'string') { entries.set(entry.id, entry); last = entry.id }
  })) return null
  const branch: Record<string, unknown>[] = []
  const seen = new Set<string>()
  let id = context.session.leafId === undefined ? last : context.session.leafId
  while (id && !seen.has(id)) {
    seen.add(id)
    const entry = entries.get(id)
    if (!entry) break
    branch.push(entry)
    id = typeof entry.parentId === 'string' ? entry.parentId : null
  }
  return branch.reverse()
}

/** One agent a `subagent` call started (Pi's subagent extension): what the
 *  call asked of it, and what it did so far as the call reports it. */
interface PiSubagent extends AgentSubagent {
  task: string
  /** Its messages, by the id their images go by. */
  messages: { id: string; message: Record<string, unknown> }[]
  error: string | null
}

const list = (value: unknown): Record<string, unknown>[] =>
  Array.isArray(value) ? value.flatMap((item) => { const record = object(item); return record ? [record] : [] }) : []

/** The agents of one call: a result says all of them, a call still running
 *  what its hook reported last, and before that what it asks for. A chain
 *  starts its agents one after another. */
function agentsOfCall(callId: string, startedAt: string, input: Record<string, unknown>, result: Record<string, unknown> | null, progress: unknown): PiSubagent[] {
  const chain = list(input.chain)
  const asked = chain.length ? chain : list(input.tasks).length ? list(input.tasks) : [input]
  const done = result ? list(object(result.details)?.results) : []
  const running = result ? [] : list(object(progress)?.results)
  // One cut off says nothing of its agents.
  const cutOff = result !== null && !done.length && /aborted/i.test(textOf(result.content))
  const known = result ? done : running
  const count = result && !cutOff ? done.length : chain.length ? Math.max(1, running.length) : asked.length
  return Array.from({ length: count }, (_, index): PiSubagent | null => {
    const run = known[index]
    const agent = run?.agent ?? asked[index]?.agent
    const task = run?.task ?? asked[index]?.task
    if (typeof agent !== 'string' || typeof task !== 'string') return null
    const id = `${callId}:${index}`
    // A running chain's earlier agents ended; a parallel one's exit code says.
    const finished = result !== null || (chain.length ? index < count - 1 : list(input.tasks).length > 0 && typeof run?.exitCode === 'number' && run.exitCode !== -1)
    const failed = finished && typeof run?.exitCode === 'number' && run.exitCode !== 0
    const error = failed ? [run.errorMessage, run.stderr].find((text) => typeof text === 'string' && text.trim()) as string | undefined : undefined
    return {
      id, title: task.trim().split('\n')[0].slice(0, 160) || agent, kind: agent, startedAt, finished, task,
      messages: list(run?.messages).map((message, at) => ({ id: `${id}:${at}`, message })), error: error?.trim() ?? null,
    }
  }).filter((subagent) => subagent !== null)
}

async function startedAgents(context: AgentSessionContext): Promise<PiSubagent[]> {
  const branch = await branchOf(context) ?? []
  const results = new Map<string, Record<string, unknown>>()
  let lastPrompt = -1
  branch.forEach((entry, index) => {
    const message = object(entry.message)
    if (message?.role === 'toolResult' && typeof message.toolCallId === 'string') results.set(message.toolCallId, message)
    if (message?.role === 'user') lastPrompt = index
  })
  return branch.flatMap((entry, index) => {
    const message = object(entry.message)
    if (message?.role !== 'assistant') return []
    return list(message.content).flatMap((block) => {
      if (block.type !== 'toolCall' || block.name !== 'subagent' || typeof block.id !== 'string') return []
      const startedAt = isoTimestamp(entry.timestamp) ?? isoTimestamp(message.timestamp) ?? new Date(0).toISOString()
      const found = agentsOfCall(block.id, startedAt, object(block.arguments) ?? {}, results.get(block.id) ?? null, context.toolProgress?.get(block.id))
      // The person went on without its result: the call was cut off.
      return index < lastPrompt ? found.map((subagent) => ({ ...subagent, finished: true })) : found
    })
  })
}

async function subagents(context: AgentSessionContext): Promise<AgentSubagent[]> {
  return (await startedAgents(context)).map(({ id, title, kind, startedAt, finished }) => ({ id, title, kind, startedAt, finished }))
}

function messagesOf(records: readonly { id: string; message: Record<string, unknown>; at?: unknown }[]): AgentConversationMessage[] {
  return records.flatMap(({ id, message, at }): AgentConversationMessage[] => {
    if (message.role !== 'user' && message.role !== 'assistant') return []
    const text = textOf(message.content).trim()
    const images = message.role === 'user' && Array.isArray(message.content)
      ? message.content.flatMap((block, index) => object(block)?.type === 'image' ? [`${id}#${index}`] : [])
      : []
    return text || images.length
      ? [{ role: message.role, text, createdAt: isoTimestamp(message.timestamp) ?? isoTimestamp(at), ...(images.length ? { files: images } : {}) }]
      : []
  })
}

async function conversation(context: AgentSessionContext): Promise<AgentConversationMessage[] | null> {
  const { subagentId } = context.session
  if (subagentId !== undefined) {
    const found = (await startedAgents(context)).find(({ id }) => id === subagentId)
    if (!found) return null
    const replies = messagesOf(found.messages.filter(({ message }) => message.role === 'assistant'))
    return [
      { role: 'user', text: found.task, createdAt: found.startedAt },
      ...replies,
      ...(replies.length === 0 && found.error ? [{ role: 'assistant' as const, text: found.error }] : []),
    ]
  }
  const branch = await branchOf(context)
  return branch && messagesOf(branch.flatMap((entry) => {
    const message = object(entry.message)
    return entry.type === 'message' && message ? [{ id: String(entry.id), message, at: entry.timestamp }] : []
  }))
}

/** An image block by its entry's id and place: `<id>#<index>`. */
async function image(context: AgentSessionContext, id: string): Promise<AgentFilePreview | null> {
  const [entryId, index] = id.split('#')
  const file = await locate(context)
  if (!file) return null
  let found: AgentFilePreview | null = null
  await forEachJsonlRecord(file, (entry) => {
    const content = object(entry.message)?.content
    if (entry.id !== entryId || !Array.isArray(content)) return
    const block = object(content[Number(index)])
    if (typeof block?.data === 'string' && typeof block.mimeType === 'string') found = { type: block.mimeType, data: block.data }
  })
  return found
}

/** Pi input excludes cache reads/writes. Count every paid response, including
 * abandoned branches and compaction/summary/standalone usage, exactly once. */
export function piUsageParser(saved?: unknown): AgentUsageLineParser | null {
  const state = object(saved)
  if (saved !== undefined && (!state || state.version !== 1)) return null
  let sessionId = typeof state?.sessionId === 'string' ? state.sessionId : ''
  let cwd = typeof state?.cwd === 'string' ? state.cwd : null
  let model = typeof state?.model === 'string' ? state.model : ''
  return {
    line(text): AgentUsageRecord[] {
      const entry = parseJsonLine(text)
      if (!entry) return []
      if (entry.type === 'session') {
        sessionId = typeof entry.id === 'string' ? entry.id : ''
        cwd = typeof entry.cwd === 'string' ? entry.cwd : null
        return []
      }
      if (entry.type === 'model_change' && typeof entry.modelId === 'string') model = entry.modelId
      const message = object(entry.message)
      const response = entry.type === 'message' && message?.role === 'assistant' ? message
        : ['usage', 'compaction', 'branch_summary'].includes(String(entry.type)) ? entry : null
      const usage = object(response?.usage)
      const timestamp = isoTimestamp(entry.timestamp)
      if (!response || !usage || !sessionId || !timestamp) return []
      return [{ sessionId, cwd, model: typeof response.model === 'string' ? response.model : model || 'unknown',
        timestampMs: Date.parse(timestamp), // Forks copy entries under a new session header; those responses were paid once.
        dedupeKey: typeof entry.id === 'string' ? `${entry.id}:${timestamp}:${response.model ?? model}` : null,
        totals: { uncachedInputTokens: tokenCount(usage.input), cachedInputTokens: tokenCount(usage.cacheRead),
          cacheCreationTokens: tokenCount(usage.cacheWrite), outputTokens: tokenCount(usage.output), reasoningTokens: 0 },
        reportedCostUsd: recordedCost(object(usage.cost)?.total) }]
    },
    state: () => ({ version: 1, sessionId, cwd, model }),
  }
}

export const piSessionStore: AgentSessionStore = {
  title, conversation, image, subagents,
  // Kept in the session that started it, not in one of its own.
  subagentSession: async ({ session }, id) => ({ ...session, subagentId: id }),
  // A subagent moves with its call's hooks before the file does.
  files: async (context) => { const file = context.session.subagentId === undefined && await locate(context); return file ? [file] : [] },
  usage: { source: { kind: 'transcripts', root: (home) => path.join(home, '.pi/agent/sessions'), parser: (_file, saved) => piUsageParser(saved) } },
}
