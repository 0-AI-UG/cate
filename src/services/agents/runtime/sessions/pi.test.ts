import { mkdtemp, mkdir, writeFile, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, expect, test } from 'vitest'
import { piSessionStore, piUsageParser } from './pi'

let directory: string | undefined
afterEach(async () => { if (directory) await rm(directory, { recursive: true, force: true }) })

test('reads only the active conversation branch and the latest native title, ignoring tool/thinking/context entries', async () => {
  directory = await mkdtemp(path.join(os.tmpdir(), 'cate-pi-store-'))
  const bucket = path.join(directory, '.pi/agent/sessions/--repo--')
  await mkdir(bucket, { recursive: true })
  const file = path.join(bucket, 'timestamp_session-1.jsonl')
  const entries = [
    { type: 'session', id: 'session-1', cwd: '/repo' },
    { type: 'message', id: 'u', parentId: null, message: { role: 'user', content: 'First prompt', timestamp: 1790000000000 } },
    { type: 'message', id: 'a', parentId: 'u', message: { role: 'assistant', content: [{ type: 'thinking', thinking: 'private' }, { type: 'text', text: 'Reply' }] } },
    { type: 'message', id: 'abandoned', parentId: 'a', message: { role: 'user', content: 'Abandoned' } },
    { type: 'message', id: 'b', parentId: 'a', message: { role: 'user', content: [{ type: 'text', text: 'Active branch' }, { type: 'image', data: 'private', mimeType: 'image/png' }] } },
    { type: 'message', id: 'tool', parentId: 'b', message: { role: 'toolResult', content: 'Tool result' } },
    { type: 'session_info', id: 'name', parentId: 'tool', name: 'Renamed' },
  ]
  await writeFile(file, entries.map((entry) => JSON.stringify(entry)).join('\n') + '\n{partial')
  const context = { homeDir: directory, session: { agentId: 'pi' as const, sessionId: 'session-1', cwd: '/repo' } }
  expect(await piSessionStore.title(context)).toBe('Renamed')
  expect((await piSessionStore.conversation(context))?.map((message) => message.text)).toEqual(['First prompt', 'Reply', 'Active branch'])
  expect((await piSessionStore.conversation({ ...context, session: { ...context.session, leafId: 'a' } }))?.map((message) => message.text)).toEqual(['First prompt', 'Reply'])
  expect(await piSessionStore.conversation({ ...context, session: { ...context.session, leafId: null } })).toEqual([])
  expect((await piSessionStore.conversation(context))?.at(-1)?.files).toEqual(['b#1'])
  expect(await piSessionStore.image(context, 'b#1')).toEqual({ type: 'image/png', data: 'private' })
  expect(await piSessionStore.files!(context)).toEqual([file])
  expect(await piSessionStore.conversation({ ...context, session: { ...context.session, sessionId: '../escape' } })).toBeNull()
})

/** A session file with these branch entries, each under the one before. */
async function piSession(...messages: Record<string, unknown>[]) {
  directory = await mkdtemp(path.join(os.tmpdir(), 'cate-pi-store-'))
  const file = path.join(directory, 'x_s.jsonl')
  const entries = messages.map((message, i) => ({ type: 'message', id: `e${i}`, parentId: i ? `e${i - 1}` : null, timestamp: '2026-10-30T10:00:00.000Z', message }))
  await writeFile(file, [{ type: 'session', id: 's' }, ...entries].map((entry) => `${JSON.stringify(entry)}\n`).join(''))
  return { homeDir: directory, session: { agentId: 'pi' as const, sessionId: 's', transcriptPath: file } }
}
const callOf = (input: Record<string, unknown>) => ({ role: 'assistant', content: [{ type: 'toolCall', id: 'c', name: 'subagent', arguments: input }] })
const said = (text: string) => ({ role: 'assistant', content: [{ type: 'text', text }] })

test('lists the agents a call started and reads their conversations, like every other CLI', async () => {
  const context = await piSession(
    { role: 'user', content: 'Go' },
    callOf({ tasks: [{ agent: 'scout', task: 'Find it\nin detail' }, { agent: 'reviewer', task: 'Check it' }] }),
    { role: 'toolResult', toolCallId: 'c', toolName: 'subagent', content: [], details: { results: [
      { agent: 'scout', task: 'Find it\nin detail', exitCode: 0, messages: [{ role: 'user', content: 'Task: Find it' }, { role: 'toolResult', content: 'x' }, said('Found.')] },
      { agent: 'reviewer', task: 'Check it', exitCode: 1, messages: [], stderr: 'No model\n' },
    ] } },
  )
  const startedAt = '2026-10-30T10:00:00.000Z'
  expect(await piSessionStore.subagents(context)).toEqual([
    { id: 'c:0', title: 'Find it', kind: 'scout', startedAt, finished: true },
    { id: 'c:1', title: 'Check it', kind: 'reviewer', startedAt, finished: true },
  ])
  const chat = async (id: string) => (await piSessionStore.conversation({ ...context, session: (await piSessionStore.subagentSession(context, id))! }))?.map(({ role, text }) => [role, text])
  expect(await chat('c:0')).toEqual([['user', 'Find it\nin detail'], ['assistant', 'Found.']])
  expect(await chat('c:1')).toEqual([['user', 'Check it'], ['assistant', 'No model']])
  expect(await chat('c:7')).toBeUndefined()
})

test('follows running subagents from what the call reports, and ends those of a call that was cut off', async () => {
  const tasks = [{ agent: 'a', task: 'One' }, { agent: 'b', task: 'Two' }]
  const states = async (context: Awaited<ReturnType<typeof piSession>>, details?: unknown) =>
    (await piSessionStore.subagents({ ...context, toolProgress: new Map([['c', details]]) })).map(({ title, finished }) => [title, finished])
  const parallel = await piSession({ role: 'user', content: 'Go' }, callOf({ tasks }))
  expect(await states(parallel)).toEqual([['One', false], ['Two', false]])
  const details = { results: [{ ...tasks[0], exitCode: 0, messages: [said('Half')] }, { ...tasks[1], exitCode: -1, messages: [] }] }
  expect(await states(parallel, details)).toEqual([['One', true], ['Two', false]])
  expect((await piSessionStore.conversation({ ...parallel, session: { ...parallel.session, subagentId: 'c:0' }, toolProgress: new Map([['c', details]]) }))?.map(({ text }) => text)).toEqual(['One', 'Half'])
  await rm(directory!, { recursive: true, force: true })
  const chain = await piSession({ role: 'user', content: 'Go' }, callOf({ chain: tasks }))
  expect(await states(chain)).toEqual([['One', false]])
  expect(await states(chain, details)).toEqual([['One', true], ['Two', false]])
  await rm(directory!, { recursive: true, force: true })
  const cut = await piSession({ role: 'user', content: 'Go' }, callOf({ agent: 'a', task: 'One' }), { role: 'user', content: 'Never mind' })
  expect(await states(cut)).toEqual([['One', true]])
  await rm(directory!, { recursive: true, force: true })
  const aborted = await piSession({ role: 'user', content: 'Go' }, callOf({ tasks }), { role: 'toolResult', toolCallId: 'c', isError: true, content: [{ type: 'text', text: 'Subagent was aborted' }], details: {} })
  expect(await states(aborted)).toEqual([['One', true], ['Two', true]])
})

test('resumes incremental usage accounting and includes compaction and standalone usage without subtracting cached input twice', () => {
  const parser = piUsageParser()!
  const line = (entry: unknown) => parser.line(JSON.stringify(entry))
  line({ type: 'session', id: 'session-1', cwd: '/repo' })
  line({ type: 'model_change', modelId: 'provider/model' })
  const usage = { input: 100, output: 20, cacheRead: 50, cacheWrite: 10, cost: { total: 0.02 } }
  const timestamp = '2026-10-30T10:00:00Z'
  const entry = { type: 'message', id: 'a', timestamp, message: { role: 'assistant', model: 'provider/model', usage } }
  const [record] = line(entry)
  expect(record).toMatchObject({ sessionId: 'session-1', cwd: '/repo', model: 'provider/model', reportedCostUsd: 0.02,
    totals: { uncachedInputTokens: 100, outputTokens: 20, cachedInputTokens: 50, cacheCreationTokens: 10 } })
  line({ type: 'session', id: 'forked-session', cwd: '/repo' })
  expect(line(entry)[0].dedupeKey, 'copied fork entries must not be charged twice').toBe(record.dedupeKey)
  line({ type: 'session', id: 'session-1', cwd: '/repo' })
  const resumed = piUsageParser(parser.state())!
  for (const type of ['compaction', 'branch_summary', 'usage']) expect(resumed.line(JSON.stringify({ type, id: type, timestamp, usage }))[0]).toMatchObject({ sessionId: 'session-1', cwd: '/repo', model: 'provider/model', reportedCostUsd: 0.02 })
  expect(resumed.line('{partial')).toEqual([])
  expect(piUsageParser({ version: 999 })).toBeNull()
})
