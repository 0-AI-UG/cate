import { readFile, readdir, stat } from 'node:fs/promises'
import path from 'node:path'
import type { AgentConversationMessage, AgentFilePreview, AgentSessionLocator, AgentSubagent, UsageAgentLimits, UsageLimitWindow } from '../../contract'
import { isoInstant, parseJsonLine, recordedCost, tokenCount } from '../usage/records'
import { WEEK_WINDOW_MINS, SESSION_WINDOW_MINS, clampPercent, probeJsonLines, sortLimitWindows } from '../usage/probe'
import { SAFE_SESSION_ID, exists, findInWorkspaceBuckets, forEachJsonlRecord, isoTimestamp, lastJsonlRecords, object } from './storeFiles'
import { conversationParser, createConversationLog } from './conversationLog'
import { readTranscript, type CreateParser } from '../transcripts'
import type { AgentSessionContext, AgentSessionStore, AgentUsage, AgentUsageLineParser, AgentUsageRecord } from './types'

const MAX_SLUG_LENGTH = 200

/**
 * Claude Code 2.1.283 keeps one JSONL per session at
 * `~/.claude/projects/<slug(cwd)>/<sessionId>.jsonl`, where the slug replaces
 * every non-alphanumeric character of the (realpath) cwd with `-`. Hooks hand
 * us that path directly; a persisted session stamp does not, so rebuild it and
 * fall back to scanning project dirs (slugs over 200 chars carry a hash).
 */
async function locateTranscript({ session, homeDir }: AgentSessionContext): Promise<string | null> {
  if (session.transcriptPath && await exists(session.transcriptPath)) return session.transcriptPath
  if (!SAFE_SESSION_ID.test(session.sessionId)) return null
  const projects = path.join(homeDir, '.claude', 'projects')
  const file = `${session.sessionId}.jsonl`
  if (session.cwd) {
    const slug = session.cwd.replace(/[^a-zA-Z0-9]/g, '-')
    if (slug.length <= MAX_SLUG_LENGTH && await exists(path.join(projects, slug, file))) {
      return path.join(projects, slug, file)
    }
  }
  return findInWorkspaceBuckets(projects, session.sessionId, file)
}

/** The latest `ai-title` of `sessionId`, carried as the parser's state. */
function titleParser(sessionId: string): CreateParser<never> {
  return (_file, state) => {
    let title = typeof state === 'string' ? state : null
    return {
      line(text) {
        const record = parseJsonLine(text)
        if (record?.type === 'ai-title'
          && record.sessionId === sessionId
          && typeof record.aiTitle === 'string'
          && record.aiTitle.trim()) {
          title = record.aiTitle
        }
        return []
      },
      state: () => title,
    }
  }
}

/**
 * Claude Code 2.1.222 writes its session-picker title into the session JSONL as
 * `{type:"ai-title", aiTitle:string, sessionId:string}`. Records are repeated
 * and may change, so the final matching record is authoritative. Runs on every
 * hook event: with `titlePositions` it reads only what was appended since the
 * last lookup (a transcript reaches tens of MB).
 */
async function title(context: AgentSessionContext): Promise<string | null> {
  const { sessionId } = context.session
  if (!sessionId) return null
  const file = await locateTranscript(context)
  if (!file) return null
  const key = `${sessionId}\0${file}`
  const read = await readTranscript(file, titleParser(sessionId), context.titlePositions?.get(key))
  if (!read) return null
  context.titlePositions?.set(key, read.position)
  return read.position.state as string | null
}

/** Slash-command echoes and local-command output Claude records as user text. */
const COMMAND_ECHO = /^<(command-name|command-message|local-command-stdout|local-command-stderr|local-command-caveat)>/
const INTERRUPT_MARKER = /^\[Request interrupted by user/

/** A prompt entered while a turn ran and taken into it: Claude records it only
 *  as an attachment, never as a `user` record. */
const queuedPrompt = (record: Record<string, unknown>): Record<string, unknown> | undefined => {
  const attachment = record.type === 'attachment' ? object(record.attachment) : undefined
  return attachment?.type === 'queued_command' && attachment.commandMode === 'prompt' && attachment.isMeta !== true ? attachment : undefined
}

const userContent = (record: Record<string, unknown>): unknown => queuedPrompt(record)?.prompt ?? object(record.message)?.content

function userMessage(record: Record<string, unknown>, sidechain: boolean): Pick<AgentConversationMessage, 'text' | 'files'> | null {
  if (record.isMeta === true || (record.isSidechain === true) !== sidechain || record.isCompactSummary === true) return null
  const origin = object(queuedPrompt(record)?.origin ?? record.origin)?.kind
  if (origin === 'peer' || origin === 'task-notification' || record.promptSource === 'system') return null
  const content = userContent(record)
  const texts = typeof content === 'string'
    ? [content]
    : Array.isArray(content)
      ? content.flatMap((block) => object(block)?.type === 'text' && typeof object(block)?.text === 'string'
        ? [object(block)!.text as string]
        : [])
      : []
  const text = texts.filter((part) => !INTERRUPT_MARKER.test(part.trim())).join('\n\n').trim()
  if (COMMAND_ECHO.test(text)) return null
  const images = typeof record.uuid !== 'string' || !Array.isArray(content) ? []
    : content.flatMap((block, index) => object(block)?.type === 'image' ? [`${record.uuid}#${index}`] : [])
  return text || images.length ? { text, ...(images.length ? { files: images } : {}) } : null
}

/**
 * Claude Code 2.1.283 transcript records (`type` discriminated):
 * - `user`: a typed/SDK prompt has string or `[{type:'text'}]` content. Tool
 *   results (all-`tool_result` arrays), `isMeta` injections, peer/task
 *   notifications, command echoes, and compaction summaries are not turns.
 * - `attachment`: only a `queued_command` of the person's is a turn.
 * - `assistant`: ONE record per content block, repeating `message.id`; blocks
 *   are complete, so text blocks of consecutive same-id records concatenate.
 *   `thinking`/`tool_use` blocks and API-error records are dropped.
 * - everything else (`ai-title`, other attachments, `system`, snapshots…) is meta.
 * Subagents live in separate files, where every record is `isSidechain`; one
 * in the session's own file is skipped.
 */
const conversationOf = (sidechain: boolean) => conversationParser(
  { assistantId: undefined as unknown, continuing: false },
  (record, state, edits) => {
    if (record.type === 'user' || queuedPrompt(record)) {
      const message = userMessage(record, sidechain)
      if (!message) return
      state.assistantId = undefined
      state.continuing = false
      edits.push({ role: 'user', ...message, createdAt: isoTimestamp(record.timestamp) })
      return
    }
    if (record.type !== 'assistant' || (record.isSidechain === true) !== sidechain || record.isApiErrorMessage === true) return
    const message = object(record.message)
    const id = message?.id
    if (id === undefined || id !== state.assistantId) {
      state.assistantId = id
      state.continuing = false
    }
    const content = Array.isArray(message?.content) ? message.content : []
    for (const block of content) {
      const text = object(block)?.type === 'text' ? object(block)?.text : undefined
      if (typeof text !== 'string' || !text.trim()) continue
      if (state.continuing) edits.push(`\n\n${text}`)
      else {
        edits.push({ role: 'assistant', text, createdAt: isoTimestamp(record.timestamp) })
        state.continuing = true
      }
    }
  },
)

const parseConversation = conversationOf(false)
const parseSubagent = conversationOf(true)
const SUBAGENTS = 'subagents'

async function conversation(context: AgentSessionContext): Promise<AgentConversationMessage[] | null> {
  const file = await locateTranscript(context)
  if (!file) return null
  const parser = path.basename(path.dirname(file)) === SUBAGENTS ? parseSubagent : parseConversation
  return (context.conversationLog ?? createConversationLog()).read(file, parser)
}

/** Claude Code 2.1.358 keeps each subagent beside the session's transcript:
 *  `<sessionId>/subagents/agent-<id>.jsonl` and `.meta.json` (`agentType`,
 *  `description`, `spawnDepth`). */
async function subagentsDir(context: AgentSessionContext): Promise<string | null> {
  const file = await locateTranscript(context)
  return file ? path.join(file.replace(/\.jsonl$/, ''), SUBAGENTS) : null
}

/** A subagent ended: its last message is a final answer, or the note of its
 *  interruption. */
async function subagentFinished(file: string): Promise<boolean> {
  const last = (await lastJsonlRecords(file)).filter((record) => record.type === 'assistant' || record.type === 'user').at(-1)
  const message = object(last?.message)
  if (last?.type === 'assistant') return message?.stop_reason === 'end_turn' || last.isApiErrorMessage === true
  const content = message?.content
  const texts = typeof content === 'string' ? [content] : Array.isArray(content) ? content.map((block) => object(block)?.text) : []
  return texts.some((text) => typeof text === 'string' && INTERRUPT_MARKER.test(text.trim()))
}

/** What was read of each subagent, until its transcript changes: a busy
 *  session has dozens, looked at again and again. */
const readSubagents = new Map<string, { stamp: string; subagent: AgentSubagent }>()
const MAX_READ_SUBAGENTS = 1_000

async function subagents(context: AgentSessionContext): Promise<AgentSubagent[]> {
  const dir = await subagentsDir(context)
  const names = dir ? await readdir(dir).catch(() => []) : []
  const found = await Promise.all(names.map(async (name): Promise<AgentSubagent | null> => {
    const id = /^agent-(.+)\.meta\.json$/.exec(name)?.[1]
    if (!dir || !id) return null
    const file = path.join(dir, `agent-${id}.jsonl`)
    const info = await stat(file).catch(() => null)
    if (!info) return null
    const stamp = `${info.mtimeMs}:${info.size}`
    const known = readSubagents.get(file)
    if (known?.stamp === stamp) return known.subagent
    let meta: Record<string, unknown> | undefined
    try { meta = object(JSON.parse(await readFile(path.join(dir, name), 'utf8'))) } catch { return null }
    const kind = typeof meta?.agentType === 'string' ? meta.agentType : undefined
    const subagent: AgentSubagent = {
      id,
      title: typeof meta?.description === 'string' && meta.description.trim() ? meta.description.trim() : kind ?? 'Agent',
      ...(kind ? { kind } : {}),
      startedAt: known?.subagent.startedAt ?? new Date(info.birthtimeMs || info.mtimeMs).toISOString(),
      finished: await subagentFinished(file),
    }
    if (readSubagents.size >= MAX_READ_SUBAGENTS) readSubagents.clear()
    readSubagents.set(file, { stamp, subagent })
    return subagent
  }))
  return found.filter((subagent) => subagent !== null).sort((a, b) => a.startedAt.localeCompare(b.startedAt))
}

async function subagentSession(context: AgentSessionContext, id: string): Promise<AgentSessionLocator | null> {
  if (!SAFE_SESSION_ID.test(id)) return null
  const dir = await subagentsDir(context)
  const transcriptPath = dir && path.join(dir, `agent-${id}.jsonl`)
  return transcriptPath && await exists(transcriptPath) ? { agentId: 'claude-code', sessionId: id, transcriptPath } : null
}

/** An image block by its record's `uuid` and place: `<uuid>#<index>`. */
async function image(context: AgentSessionContext, id: string): Promise<AgentFilePreview | null> {
  const [uuid, index] = id.split('#')
  const file = await locateTranscript(context)
  if (!file) return null
  let found: AgentFilePreview | null = null
  await forEachJsonlRecord(file, (record) => {
    if (found || record.uuid !== uuid) return
    const content = userContent(record)
    const source = object(object(Array.isArray(content) ? content[Number(index)] : undefined)?.source)
    if (source?.type === 'base64' && typeof source.media_type === 'string' && typeof source.data === 'string') {
      found = { type: source.media_type, data: source.data }
    }
  })
  return found
}

const files = async (context: AgentSessionContext): Promise<string[]> => {
  const file = await locateTranscript(context)
  return file ? [file] : []
}

// --- Usage ---------------------------------------------------------------------------

/**
 * Every content-block record of an assistant message repeats the message's
 * complete `usage`, and resumed or forked sessions copy records into their
 * own files: repeats share `message.id:requestId` (as in ccusage) and count
 * once. Thinking tokens are folded into `output_tokens`.
 */
export function claudeUsageRecord(text: string): AgentUsageRecord | null {
  if (!text.includes('"usage"')) return null
  const record = parseJsonLine(text)
  if (record?.type !== 'assistant') return null
  const message = object(record.message)
  const usage = object(message?.usage)
  const timestampMs = typeof record.timestamp === 'string' ? Date.parse(record.timestamp) : NaN
  const model = typeof message?.model === 'string' ? message.model : ''
  if (!message || !usage || Number.isNaN(timestampMs) || !model) return null
  const messageId = typeof message.id === 'string' ? message.id : null
  const requestId = typeof record.requestId === 'string' ? record.requestId : null
  return {
    timestampMs,
    model,
    sessionId: typeof record.sessionId === 'string' ? record.sessionId : '',
    cwd: typeof record.cwd === 'string' ? record.cwd : null,
    totals: {
      uncachedInputTokens: tokenCount(usage.input_tokens),
      cachedInputTokens: tokenCount(usage.cache_read_input_tokens),
      cacheCreationTokens: tokenCount(usage.cache_creation_input_tokens),
      outputTokens: tokenCount(usage.output_tokens),
      reasoningTokens: 0,
    },
    reportedCostUsd: recordedCost(record.costUSD),
    dedupeKey: messageId === null && requestId === null ? null : `${messageId ?? ''}:${requestId ?? ''}`,
  }
}

const statelessParser: AgentUsageLineParser = {
  line: (text) => {
    const record = claudeUsageRecord(text)
    return record ? [record] : []
  },
  state: () => null,
}

/** `max`, `claude_max_20x_subscription`… as the plan Claude shows. */
export function claudePlanLabel(subscriptionType: unknown): string | undefined {
  if (typeof subscriptionType !== 'string' || !subscriptionType.trim()) return undefined
  const key = subscriptionType.toLowerCase().replace(/[\s_-]+/g, '').replace(/^claude/, '').replace(/subscription$/, '')
  const label = ({ max: 'Max', maxplan: 'Max', max5: 'Max 5x', max5x: 'Max 5x', max20: 'Max 20x', max20x: 'Max 20x', enterprise: 'Enterprise', team: 'Team', pro: 'Pro', free: 'Free' } as Record<string, string>)[key]
    ?? subscriptionType.split(/[\s_-]+/).filter(Boolean).map((part) => part[0].toUpperCase() + part.slice(1).toLowerCase()).join(' ')
  return `Claude ${label} Subscription`
}

/** A `get_usage` control response: the account windows, plus model-scoped
 *  weeklies under `rate_limits.model_scoped`. Percentages are 0-100. */
export function claudeUsageLimits(response: Record<string, unknown>, account: Record<string, unknown> | undefined, checkedAt: string): UsageAgentLimits {
  const email = typeof account?.email === 'string' ? account.email : undefined
  const plan = claudePlanLabel(response.subscription_type ?? account?.subscriptionType)
  const base = { agent: 'claude-code' as const, checkedAt, ...(email ? { email } : {}), ...(plan ? { plan } : {}) }
  const rateLimits = object(response.rate_limits)
  if (response.rate_limits_available !== true || !rateLimits) return { ...base, windows: [], unavailable: { reason: 'unsupported' } }
  const windows: UsageLimitWindow[] = []
  const add = (id: string, kind: UsageLimitWindow['kind'], label: string, mins: number, raw: unknown) => {
    const window = object(raw)
    if (typeof window?.utilization !== 'number') return
    const resetsAt = isoInstant(window.resets_at)
    windows.push({ id, kind, label, windowDurationMins: mins, usedPercent: clampPercent(window.utilization), ...(resetsAt ? { resetsAt } : {}) })
  }
  add('five_hour', 'session', 'Session', SESSION_WINDOW_MINS, rateLimits.five_hour)
  add('seven_day', 'weekly', 'Weekly', WEEK_WINDOW_MINS, rateLimits.seven_day)
  for (const scoped of Array.isArray(rateLimits.model_scoped) ? rateLimits.model_scoped : []) {
    const name = object(scoped)?.display_name
    if (typeof name === 'string') add(`seven_day_${name.toLowerCase().replace(/[^a-z0-9]+/g, '_')}`, 'weekly', `Weekly · ${name}`, WEEK_WINDOW_MINS, scoped)
  }
  return { ...base, windows: sortLimitWindows(windows) }
}

/** Claude Code's stream-json control protocol: `initialize` (the account) and
 *  `get_usage`. No prompt is written, so no model request starts. */
const claudeUsage: AgentUsage = {
  source: {
    kind: 'transcripts',
    root: (homeDir) => path.join(homeDir, '.claude', 'projects'),
    parser: (_file, state) => state === undefined || state === null ? statelessParser : null,
  },
  async limits({ cwd, env, now }) {
    let account: Record<string, unknown> | undefined
    const usage = await probeJsonLines<Record<string, unknown>>({
      command: 'claude',
      args: ['--output-format', 'stream-json', '--verbose', '--input-format', 'stream-json', '--strict-mcp-config', '--setting-sources', ''],
      cwd,
      env: { ...env, ENABLE_CLAUDEAI_MCP_SERVERS: 'false', CLAUDE_CODE_AUTO_CONNECT_IDE: '0', CLAUDE_CODE_IDE_SKIP_AUTO_INSTALL: '1' },
      converse: (send, line) => {
        if (line) return
        send({ type: 'control_request', request_id: 'cate-init', request: { subtype: 'initialize' } })
        send({ type: 'control_request', request_id: 'cate-usage', request: { subtype: 'get_usage' } })
      },
      answer: (line) => {
        const response = line.type === 'control_response' ? object(line.response) : undefined
        if (response?.request_id === 'cate-init') account = object(object(response.response)?.account)
        if (response?.request_id !== 'cate-usage') return undefined
        if (response.subtype !== 'success') throw new Error(typeof response.error === 'string' ? response.error : 'Claude Code could not read usage.')
        return object(response.response) ?? {}
      },
    })
    return claudeUsageLimits(usage, account, now.toISOString())
  },
}

export const claudeSessionStore: AgentSessionStore = { title, conversation, files, subagents, subagentSession, image, usage: claudeUsage }
