import { spawn } from 'node:child_process'
import { mkdtemp, open, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import type { AgentConversationMessage, AgentFilePreview, AgentSessionLocator, AgentSubagent } from '../../contract'
import { recordedCost, tokenCount, totalTokens } from '../usage/records'
import { dataUrlImage, isoTimestamp, withReadOnlySqlite } from './storeFiles'
import type { AgentSessionContext, AgentSessionStore, AgentUsage, AgentUsageRecord } from './types'

function databasePath(homeDir: string): string {
  return path.join(homeDir, '.local', 'share', 'opencode', 'opencode.db')
}

function parseJson(value: unknown): Record<string, unknown> | null {
  if (typeof value !== 'string') return null
  try {
    const parsed: unknown = JSON.parse(value)
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed as Record<string, unknown> : null
  } catch {
    return null
  }
}

/**
 * OpenCode 1.18.3 stores the session-picker title in the `title` column of the
 * `session` table in `~/.local/share/opencode/opencode.db`. Session ids are the
 * table's primary key, and generated titles replace the value in place.
 */
async function title({ session, homeDir }: AgentSessionContext): Promise<string | null> {
  if (!session.sessionId) return null
  const row = await withReadOnlySqlite(databasePath(homeDir), (database) =>
    database.prepare('SELECT title FROM session WHERE id = ? LIMIT 1')
      .get(session.sessionId) as { title?: unknown } | undefined)
  return typeof row?.title === 'string' && row.title.trim() ? row.title : null
}

interface MessageRow { id: string; time_created: number; data: string }
interface PartRow { id: string; message_id: string; data: string }
interface SessionMessageRow { type: string; time_created: number; data: string }

/** Visible text of an OpenCode message: its text parts, excluding synthetic
 *  (tool-announcement) and ignored parts. */
function textFromParts(parts: Record<string, unknown>[]): string {
  return parts
    .filter((part) => part.type === 'text' && part.synthetic !== true && part.ignored !== true && typeof part.text === 'string')
    .map((part) => part.text as string)
    .join('')
}

/** The images of a message: its file parts, by path when they are files, else
 *  by the part's id. */
function imagesFromParts(parts: Record<string, unknown>[]): string[] {
  return parts.flatMap((part) => {
    if (part.type !== 'file' || typeof part.mime !== 'string' || !part.mime.startsWith('image/') || typeof part.url !== 'string') return []
    if (part.url.startsWith('file://')) {
      try { return [fileURLToPath(part.url)] } catch { return [] }
    }
    return dataUrlImage(part.url) ? [part.partId as string] : []
  })
}

async function image({ homeDir, session }: AgentSessionContext, id: string): Promise<AgentFilePreview | null> {
  return withReadOnlySqlite(databasePath(homeDir), (database) => {
    const row = database.prepare('SELECT data FROM part WHERE id = ? AND session_id = ?').get(id, session.sessionId) as { data?: unknown } | undefined
    return dataUrlImage(parseJson(row?.data)?.url)
  })
}

/** OpenCode runs a subagent as a session of its own, with `parent_id`. It
 *  ended when its last message is an answer that asks for no more tools, or
 *  failed or was aborted. */
async function subagents({ homeDir, session }: AgentSessionContext): Promise<AgentSubagent[]> {
  return await withReadOnlySqlite(databasePath(homeDir), (database) => {
    const last = database.prepare('SELECT data FROM message WHERE session_id = ? ORDER BY id DESC LIMIT 1')
    const rows = database.prepare('SELECT id, title, agent, time_created FROM session WHERE parent_id = ? ORDER BY time_created, id')
      .all(session.sessionId) as unknown as { id: string; title: string; agent: string | null; time_created: number }[]
    return rows.map((row): AgentSubagent => {
      const message = parseJson((last.get(row.id) as { data?: unknown } | undefined)?.data)
      const completed = (message?.time as Record<string, unknown> | undefined)?.completed !== undefined
      return {
        id: row.id,
        title: row.title.trim() || 'Agent',
        ...(row.agent ? { kind: row.agent } : {}),
        startedAt: isoTimestamp(row.time_created) ?? new Date(0).toISOString(),
        finished: message?.role === 'assistant' && (message.error !== undefined || (completed && message.finish !== 'tool-calls')),
      }
    })
  }) ?? []
}

const subagentSession = async (_context: AgentSessionContext, id: string): Promise<AgentSessionLocator> => ({ agentId: 'opencode', sessionId: id })

/** OpenCode's newer `session_message` rows carry text directly (user) or as
 *  content parts (assistant). */
function textFromSessionMessage(data: Record<string, unknown>): string {
  if (typeof data.text === 'string') return data.text
  if (typeof data.content === 'string') return data.content
  if (Array.isArray(data.content)) {
    return textFromParts(data.content.filter((part): part is Record<string, unknown> =>
      !!part && typeof part === 'object' && !Array.isArray(part)))
  }
  return ''
}

/**
 * OpenCode 1.18 keeps every session in one SQLite store. A message is a
 * `message` row (`data.role` user/assistant) whose visible text lives in its
 * `part` rows of `data.type: 'text'`; ids are monotonic, so id order is
 * conversation order. Some 1.18.3 sessions instead store turns in
 * `session_message` (ordered by `seq`) with no `message` rows; that table is
 * the fallback.
 */
async function conversation({ session, homeDir }: AgentSessionContext): Promise<AgentConversationMessage[] | null> {
  if (!session.sessionId) return null
  return withReadOnlySqlite(databasePath(homeDir), (database) => {
    const rows = database.prepare('SELECT id, time_created, data FROM message WHERE session_id = ? ORDER BY id')
      .all(session.sessionId) as unknown as MessageRow[]
    if (rows.length > 0) {
      const partRows = database.prepare('SELECT id, message_id, data FROM part WHERE session_id = ? ORDER BY id')
        .all(session.sessionId) as unknown as PartRow[]
      const partsByMessage = new Map<string, Record<string, unknown>[]>()
      for (const row of partRows) {
        const part = parseJson(row.data)
        if (!part) continue
        const parts = partsByMessage.get(row.message_id) ?? []
        parts.push({ ...part, partId: row.id })
        partsByMessage.set(row.message_id, parts)
      }
      const messages: AgentConversationMessage[] = []
      for (const row of rows) {
        const role = parseJson(row.data)?.role
        if (role !== 'user' && role !== 'assistant') continue
        const parts = partsByMessage.get(row.id) ?? []
        // It keeps the line breaks around a prompt, which the other CLIs drop.
        const text = role === 'user' ? textFromParts(parts).trim() : textFromParts(parts)
        const images = imagesFromParts(parts)
        if (!text.trim() && !images.length) continue
        const createdAt = isoTimestamp(row.time_created)
        messages.push({ role, text, ...(createdAt ? { createdAt } : {}), ...(images.length ? { files: images } : {}) })
      }
      return messages
    }

    let sessionRows: SessionMessageRow[]
    try {
      sessionRows = database.prepare('SELECT type, time_created, data FROM session_message WHERE session_id = ? ORDER BY seq')
        .all(session.sessionId) as unknown as SessionMessageRow[]
    } catch {
      // Older stores have no session_message table.
      return []
    }
    const messages: AgentConversationMessage[] = []
    for (const row of sessionRows) {
      if (row.type !== 'user' && row.type !== 'assistant') continue
      const data = parseJson(row.data)
      if (!data) continue
      const text = row.type === 'user' ? textFromSessionMessage(data).trim() : textFromSessionMessage(data)
      if (!text.trim()) continue
      const createdAt = isoTimestamp(row.time_created)
      messages.push({ role: row.type, text, ...(createdAt ? { createdAt } : {}) })
    }
    return messages
  })
}

/** SQLite in WAL mode: a write lands in `-wal` first. */
const files = async ({ homeDir }: AgentSessionContext): Promise<string[]> => {
  const database = databasePath(homeDir)
  return [database, `${database}-wal`]
}

/**
 * Each assistant `message` row's `data` carries `tokens` (`input` excludes the
 * cache; `reasoning` is apart from `output`), `cost` (0 for subscription
 * providers, priced instead), `modelID` and `path.cwd`.
 */
export function openCodeUsageRecord(row: { session_id: string; time_created: number; data: string }): AgentUsageRecord | null {
  const data = parseJson(row.data)
  const tokens = data?.tokens as Record<string, unknown> | undefined
  if (!data || typeof data.modelID !== 'string' || !tokens || typeof tokens !== 'object') return null
  const cache = (tokens.cache ?? {}) as Record<string, unknown>
  const reasoning = tokenCount(tokens.reasoning)
  const totals = {
    uncachedInputTokens: tokenCount(tokens.input),
    cachedInputTokens: tokenCount(cache.read),
    cacheCreationTokens: tokenCount(cache.write),
    outputTokens: tokenCount(tokens.output) + reasoning,
    reasoningTokens: reasoning,
  }
  if (totalTokens(totals) === 0) return null
  const completed = (data.time as Record<string, unknown> | undefined)?.completed
  const cwd = (data.path as Record<string, unknown> | undefined)?.cwd
  return {
    timestampMs: typeof completed === 'number' && Number.isFinite(completed) ? completed : row.time_created,
    model: data.modelID,
    sessionId: row.session_id,
    cwd: typeof cwd === 'string' ? cwd : null,
    totals,
    reportedCostUsd: recordedCost(data.cost),
    dedupeKey: null,
  }
}

const openCodeUsage: AgentUsage = {
  source: {
    kind: 'store',
    location: databasePath,
    async records(homeDir, sinceMs) {
      const rows = await withReadOnlySqlite(databasePath(homeDir), (database) => database.prepare(
        `SELECT session_id, time_created, data FROM message WHERE time_created >= ? AND json_extract(data, '$.role') = 'assistant'`,
      ).all(sinceMs) as unknown as { session_id: string; time_created: number; data: string }[])
      return rows?.flatMap((row) => openCodeUsageRecord(row) ?? []) ?? null
    },
  },
}

const RELOCATE_TIMEOUT_MS = 15_000

function runOpenCode(args: string[], cwd: string, env: NodeJS.ProcessEnv, stdout: number | 'ignore'): Promise<void> {
  return new Promise((resolve, reject) => {
    const child = spawn('opencode', args, {
      cwd, env, stdio: ['ignore', stdout, 'pipe'], timeout: RELOCATE_TIMEOUT_MS, windowsHide: true,
      // npm installs `opencode.cmd` on Windows, which only a shell runs.
      shell: process.platform === 'win32',
    })
    let stderr = ''
    child.stderr!.setEncoding('utf8').on('data', (chunk: string) => { stderr = (stderr + chunk).slice(-2_000) })
    child.on('error', reject)
    child.on('close', (code) => code === 0 ? resolve() : reject(new Error(`opencode ${args[0]} failed (${code}): ${stderr.trim()}`)))
  })
}

/** An import gives a session the directory it runs in and keeps its id and
 *  everything else (verified live). */
async function relocate(sessionId: string, to: string, env: NodeJS.ProcessEnv): Promise<void> {
  // Private to the user: it holds the conversation.
  const directory = await mkdtemp(path.join(tmpdir(), 'cate-opencode-'))
  // Neither command needs config or plugins. With them it starts installing
  // plugin dependencies, exits meanwhile, and leaves a lock behind that the
  // session's own start then waits on.
  const isolated = {
    ...env, OPENCODE_DISABLE_PROJECT_CONFIG: '1',
    XDG_CONFIG_HOME: path.join(directory, 'config'), XDG_STATE_HOME: path.join(directory, 'state'),
  }
  try {
    const file = path.join(directory, 'session.json')
    // Straight to a file: opencode cuts a large export short in a pipe.
    const output = await open(file, 'w', 0o600)
    try { await runOpenCode(['export', sessionId], to, isolated, output.fd) } finally { await output.close() }
    await runOpenCode(['import', process.platform === 'win32' ? `"${file}"` : file], to, isolated, 'ignore')
  } finally {
    await rm(directory, { recursive: true, force: true })
  }
}

export const openCodeSessionStore: AgentSessionStore = { title, conversation, files, subagents, subagentSession, image, relocate, usage: openCodeUsage }
