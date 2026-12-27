import { mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import type { AgentSessionLocator } from './types'
import { codexSessionStore, codexUsageLimits, codexUsageParser } from './codex'

let homeDir = ''
const sqlite = await import('node:sqlite').then(() => true, () => false)

beforeEach(async () => {
  homeDir = await mkdtemp(path.join(os.tmpdir(), 'cate-codex-title-'))
})

afterEach(async () => {
  await rm(homeDir, { recursive: true, force: true })
})

function session(sessionId: string): AgentSessionLocator {
  return { agentId: 'codex', sessionId }
}

async function writeIndex(lines: string[]): Promise<void> {
  const codexDir = path.join(homeDir, '.codex')
  await mkdir(codexDir)
  await writeFile(path.join(codexDir, 'session_index.jsonl'), `${lines.join('\n')}\n`)
}

describe('Codex session title', () => {
  it('reads Codex 0.153 SessionIndexEntry.thread_name for the session id', async () => {
    // Pinned from Codex 0.153 rollout/src/session_index.rs: one JSON object per
    // line with exactly the join key, native chat title, and update timestamp.
    await writeIndex([
      JSON.stringify({ id: 'other-session', thread_name: 'Other chat', updated_at: '2026-09-03T10:00:00Z' }),
      JSON.stringify({ id: 'session-1', thread_name: 'Automatic terminal titles', updated_at: '2026-09-03T10:01:00Z' }),
    ])

    await expect(codexSessionStore.title({ session: session('session-1'), homeDir }))
      .resolves.toBe('Automatic terminal titles')
  })

  it('uses the last appended entry when Codex renames a thread', async () => {
    await writeIndex([
      JSON.stringify({ id: 'session-1', thread_name: 'Original title', updated_at: '2026-09-03T10:00:00Z' }),
      JSON.stringify({ id: 'session-1', thread_name: 'Renamed title', updated_at: '2026-09-03T10:05:00Z' }),
    ])

    await expect(codexSessionStore.title({ session: session('session-1'), homeDir }))
      .resolves.toBe('Renamed title')
  })

  it('ignores malformed and incomplete rows without losing an earlier title', async () => {
    await writeIndex([
      '{not json}',
      JSON.stringify({ id: 'session-1', title: 'Wrong schema', updated_at: '2026-09-03T10:00:00Z' }),
      JSON.stringify({ id: 'session-1', thread_name: 'Complete title', updated_at: '2026-09-03T10:01:00Z' }),
      '{"id":"session-1","thread_name":',
    ])

    await expect(codexSessionStore.title({ session: session('session-1'), homeDir }))
      .resolves.toBe('Complete title')
  })

  it('returns null when the session or index is unavailable', async () => {
    await expect(codexSessionStore.title({ session: session(''), homeDir })).resolves.toBeNull()
    await expect(codexSessionStore.title({ session: session('missing'), homeDir })).resolves.toBeNull()
  })
})

describe('Codex session conversation', () => {
  const line = (timestamp: string, type: string, payload: unknown) => JSON.stringify({ timestamp, type, payload })

  async function writeRollout(relativeDir: string, sessionId: string, lines: string[]): Promise<string> {
    const dir = path.join(homeDir, '.codex', relativeDir)
    await mkdir(dir, { recursive: true })
    const file = path.join(dir, `rollout-2026-09-27T20-09-29-${sessionId}.jsonl`)
    await writeFile(file, `${lines.join('\n')}\n`)
    return file
  }

  it('reads paginated UI items and ignores the injected model channel', async () => {
    // Pinned from Codex 0.157 rollouts: the UI channel (`event_msg`) carries only
    // what the user saw; `response_item` repeats it with AGENTS.md context.
    const file = await writeRollout('sessions/2026/09/27', 'session-1', [
      line('2026-09-27T18:09:29.000Z', 'session_meta', { id: 'session-1', history_mode: 'paginated' }),
      line('2026-09-27T18:09:29.100Z', 'response_item', { type: 'message', role: 'user', content: [{ type: 'input_text', text: '# AGENTS.md instructions' }] }),
      line('2026-09-27T18:09:29.502Z', 'event_msg', { type: 'item_completed', item: { type: 'UserMessage', content: [{ type: 'text', text: 'Start the spec', text_elements: [] }] } }),
      line('2026-09-27T18:09:30.000Z', 'event_msg', { type: 'item_completed', item: { type: 'Reasoning', content: [] } }),
      line('2026-09-27T18:09:31.000Z', 'event_msg', { type: 'item_completed', item: { type: 'CommandExecution', command: 'ls' } }),
      line('2026-09-27T18:09:33.977Z', 'event_msg', { type: 'item_completed', item: { type: 'AgentMessage', content: [{ type: 'Text', text: 'Looking at the runtime.' }], phase: 'commentary' } }),
      line('2026-09-27T18:09:40.000Z', 'event_msg', { type: 'item_completed', item: { type: 'AgentMessage', content: [{ type: 'Text', text: 'Done.' }], phase: 'final_answer' } }),
      line('2026-09-27T18:09:41.000Z', 'event_msg', { type: 'task_complete' }),
      '{"timestamp":"2026-09-27T18:09:42.000Z","type":"event_msg","payload":{"type":"item_comp',
    ])

    await expect(codexSessionStore.conversation({ session: { agentId: 'codex', sessionId: 'session-1', transcriptPath: file }, homeDir }))
      .resolves.toEqual([
        { role: 'user', text: 'Start the spec', createdAt: '2026-09-27T18:09:29.502Z' },
        { role: 'assistant', text: 'Looking at the runtime.', createdAt: '2026-09-27T18:09:33.977Z' },
        { role: 'assistant', text: 'Done.', createdAt: '2026-09-27T18:09:40.000Z' },
      ])
  })

  it('keeps the images of a prompt: files by path, others by an id their bytes are read with', async () => {
    const file = await writeRollout('sessions/2026/09/28', 'images-1', [
      line('2026-09-28T10:00:00.000Z', 'event_msg', { type: 'item_completed', item: { type: 'UserMessage', content: [
        { type: 'text', text: 'Look' }, { type: 'local_image', path: '/tmp/a.png' }, { type: 'image', image_url: 'data:image/png;base64,AAAA' },
      ] } }),
    ])
    const context = { session: { agentId: 'codex' as const, sessionId: 'images-1', transcriptPath: file }, homeDir }
    const id = '2026-09-28T10:00:00.000Z#1'
    await expect(codexSessionStore.conversation(context)).resolves.toMatchObject([{ text: 'Look', files: ['/tmp/a.png', id] }])
    await expect(codexSessionStore.image(context, id)).resolves.toEqual({ type: 'image/png', data: 'AAAA' })
  })

  it.runIf(sqlite)('lists the threads a session spawned, finished by their last turn event, without deleted ones', async () => {
    const event = (type: string) => line('2026-09-28T10:00:00.000Z', 'event_msg', { type })
    const done = await writeRollout('sessions/2026/09/28', 'child-done', [event('task_started'), event('task_complete')])
    const busy = await writeRollout('sessions/2026/09/28', 'child-busy', [event('task_complete'), event('task_started')])
    const { DatabaseSync } = await import('node:sqlite')
    const db = new DatabaseSync(path.join(homeDir, '.codex', 'state_5.sqlite'))
    db.exec(`CREATE TABLE threads (id TEXT, rollout_path TEXT, created_at INTEGER, title TEXT, agent_nickname TEXT, agent_role TEXT);
      CREATE TABLE thread_spawn_edges (parent_thread_id TEXT, child_thread_id TEXT, status TEXT);`)
    const thread = db.prepare('INSERT INTO threads VALUES (?, ?, ?, ?, ?, ?)')
    thread.run('child-done', done, 1790000000, 'Find the bug\nin detail', 'Ada', 'explorer')
    thread.run('child-gone', '/missing/rollout.jsonl', 1790000002, 'Deleted', null, null)
    thread.run('child-busy', busy, 1790000001, '', 'Bo', null)
    db.exec(`INSERT INTO thread_spawn_edges VALUES ('root', 'child-done', 'open'), ('root', 'child-busy', 'open'), ('root', 'child-gone', 'open'), ('other', 'x', 'open')`)
    db.close()
    const context = { session: session('root'), homeDir }
    await expect(codexSessionStore.subagents!(context)).resolves.toEqual([
      { id: 'child-done', title: 'Find the bug', kind: 'explorer', startedAt: new Date(1790000000_000).toISOString(), finished: true },
      { id: 'child-busy', title: 'Bo', startedAt: new Date(1790000001_000).toISOString(), finished: false },
    ])
    await expect(codexSessionStore.subagentSession!(context, 'child-done')).resolves.toMatchObject({ sessionId: 'child-done', transcriptPath: done })
  })

  it('reads legacy user_message / agent_message rollouts found by session id', async () => {
    await writeRollout('sessions/2026/08/01', 'legacy-1', [
      line('2026-08-01T10:00:00.000Z', 'event_msg', { type: 'user_message', message: 'Old prompt', files: [] }),
      line('2026-08-01T10:00:05.000Z', 'event_msg', { type: 'agent_reasoning', text: 'thinking' }),
      line('2026-08-01T10:00:09.000Z', 'event_msg', { type: 'agent_message', message: 'Old answer', phase: 'final_answer' }),
    ])

    await expect(codexSessionStore.conversation({ session: { agentId: 'codex', sessionId: 'legacy-1' }, homeDir }))
      .resolves.toEqual([
        { role: 'user', text: 'Old prompt', createdAt: '2026-08-01T10:00:00.000Z' },
        { role: 'assistant', text: 'Old answer', createdAt: '2026-08-01T10:00:09.000Z' },
      ])
  })

  it('falls back to archived rollouts and returns null for unknown sessions', async () => {
    await writeRollout('archived_sessions', 'archived-1', [
      line('2026-07-01T10:00:00.000Z', 'event_msg', { type: 'user_message', message: 'Archived prompt' }),
    ])

    await expect(codexSessionStore.conversation({ session: { agentId: 'codex', sessionId: 'archived-1' }, homeDir }))
      .resolves.toEqual([{ role: 'user', text: 'Archived prompt', createdAt: '2026-07-01T10:00:00.000Z' }])
    await expect(codexSessionStore.conversation({ session: { agentId: 'codex', sessionId: 'missing' }, homeDir }))
      .resolves.toBeNull()
  })
})

describe('Codex usage', () => {
  const tokenCount = (at: string, input: number) => JSON.stringify({ timestamp: at, type: 'event_msg', payload: { type: 'token_count', info: { last_token_usage: { input_tokens: input, cached_input_tokens: 40, output_tokens: 20, reasoning_output_tokens: 5 } } } })

  it('carries model and cwd forward, drops re-emitted events and resumes from its state', () => {
    const parser = codexUsageParser()
    parser.line(JSON.stringify({ timestamp: '2026-10-01T10:00:00Z', type: 'session_meta', payload: { id: 'sess', cwd: '/repo' } }))
    // No model yet: not counted, and the re-emission once it is known still counts.
    expect(parser.line(tokenCount('2026-10-01T10:00:01Z', 100))).toEqual([])
    parser.line(JSON.stringify({ timestamp: '2026-10-01T10:00:01Z', type: 'turn_context', payload: { model: 'gpt-5' } }))
    expect(parser.line(tokenCount('2026-10-01T10:00:02Z', 100))).toEqual([expect.objectContaining({
      model: 'gpt-5', sessionId: 'sess', cwd: '/repo', totals: { uncachedInputTokens: 60, cachedInputTokens: 40, cacheCreationTokens: 0, outputTokens: 20, reasoningTokens: 5 },
    })])
    const resumed = codexUsageParser(JSON.parse(JSON.stringify(parser.state())))
    expect(resumed.line(tokenCount('2026-10-01T10:00:03Z', 100))).toEqual([])
    expect(resumed.line(tokenCount('2026-10-01T10:00:04Z', 200))).toHaveLength(1)
  })

  it('skips the parent history a fork copies in', () => {
    const parser = codexUsageParser()
    parser.line(JSON.stringify({ timestamp: '2026-10-01T11:00:00Z', type: 'session_meta', payload: { id: 'child', forked_from_id: 'sess' } }))
    parser.line(JSON.stringify({ timestamp: '2026-10-01T11:00:00Z', type: 'turn_context', payload: { model: 'gpt-5' } }))
    expect(parser.line(tokenCount('2026-10-01T11:00:00.010Z', 100))).toEqual([])
    expect(parser.line(tokenCount('2026-10-01T11:00:09Z', 200))).toHaveLength(1)
  })

  it('maps rate limits and reset credits', () => {
    const limits = codexUsageLimits(
      { account: { type: 'chatgpt', email: 'a@b.c', planType: 'plus' } },
      { rateLimitsByLimitId: { codex: { limitId: 'codex', primary: { usedPercent: 12, windowDurationMins: 300, resetsAt: 1792291531 }, secondary: { usedPercent: 3, windowDurationMins: 10080 } } },
        rateLimitResetCredits: { availableCount: 2, credits: [{ status: 'available', expiresAt: 1793295019 }] } },
      'now',
    )
    expect(limits.plan).toBe('ChatGPT Plus Subscription')
    expect(limits.windows.map((w) => [w.kind, w.usedPercent])).toEqual([['session', 12], ['weekly', 3]])
    expect(limits.resetCredits?.availableCount).toBe(2)
    expect(codexUsageLimits({ account: null }, {}, 'now').unavailable?.reason).toBe('unsupported')
  })
})


describe('Codex process session identity', () => {
  async function rollout(id: string, source: unknown = 'cli', cwd = '/repo'): Promise<string> {
    const dir = path.join(homeDir, '.codex', 'sessions', '2026', '11', '02')
    await mkdir(dir, { recursive: true })
    const file = path.join(dir, `rollout-2026-11-02T12-00-00-${id}.jsonl`)
    await writeFile(file, JSON.stringify({ type: 'session_meta', payload: { id, source, cwd } }) + '\n')
    return file
  }

  it('binds only the root rollout held by this process, ignoring subagents', async () => {
    const root = await rollout('root')
    const child = await rollout('child', { subagent: { thread_spawn: { parent_thread_id: 'root' } } })
    await expect(codexSessionStore.processSession!([root, child, root], homeDir)).resolves.toMatchObject({ agentId: 'codex', sessionId: 'root', cwd: '/repo' })
  })

  it('refuses ambiguous, missing, partial, and unrelated files', async () => {
    const first = await rollout('first')
    const second = await rollout('second')
    await expect(codexSessionStore.processSession!([first, second], homeDir)).resolves.toBeNull()
    await expect(codexSessionStore.processSession!([], homeDir)).resolves.toBeNull()
    await writeFile(first, '{"type":"session_meta"')
    await expect(codexSessionStore.processSession!([first], homeDir)).resolves.toBeNull()
    await expect(codexSessionStore.processSession!([second], '/other-home')).resolves.toBeNull()
  })
})
